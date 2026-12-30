//! `kannaka swarm` handlers — peer discovery, exemplar broadcast,
//! cross-agent absorb, work-queue serve/worker, and the directed/broadcast
//! `kannaka ask` serve loop (ADR-0026).
//!
//! Extracted from `bin/kannaka.rs` in v0.3.29 following the pattern
//! documented in `handlers/substrate.rs`. The largest single extraction
//! this session — moves ~830 lines including the 8 public swarm
//! handlers and the private helpers (_handle_serve_msg, _process_work_msg,
//! _neighbors_reply) that are only called from within this module.

use std::collections::BTreeSet;
use std::process;

use super::{data_dir, resolve_nats_url, store_dir, KannakaConfig};
#[cfg(feature = "nats")]
use super::{flag_value, parse_flag_value};

#[cfg(feature = "nats")]
use kannaka_memory::nats::SubEvent;

/// Stderr warning for unrecognized `--flags` in non-text handlers. Unknown
/// flags used to be silently swallowed by `_ => i += 1` arms, so typos like
/// `--thresold 0.5` vanished without a trace.
#[cfg(feature = "nats")]
fn warn_unknown_flag(ctx: &str, arg: &str) {
    if arg.starts_with("--") {
        eprintln!("[{ctx}] ignoring unknown flag: {arg}");
    }
}

/// Where the identities this node has published exemplars under are recorded.
#[cfg(feature = "nats")]
fn published_identities_path(cfg: &KannakaConfig) -> std::path::PathBuf {
    store_dir(cfg).join("published-identities.json")
}

/// Remember that this node published as `agent_id` (#890).
///
/// `swarm exemplars publish --agent-id X` publishes under X, on the subject
/// `KANNAKA.exemplar.X.<cluster>` and with `"agent_id": X` in the payload. The
/// absorb sweeps then compared the incoming source against `cfg.agent.id`
/// ALONE, so the node's own material came back as a peer's: false cross-agent
/// novelty, provenance stamped `swarm:<override>`, and autoabsorb quota spent
/// on its own output.
///
/// The override is a run-time argument, so absorb cannot infer it — it has to
/// be recorded when it is used. Best-effort: a node that cannot write this
/// file is no worse off than before the fix.
#[cfg(feature = "nats")]
fn record_published_identity(cfg: &KannakaConfig, agent_id: &str) {
    if agent_id == cfg.agent.id || agent_id.is_empty() {
        return; // the config identity is always self; nothing to remember
    }
    let path = published_identities_path(cfg);
    let mut ids = read_published_identities(cfg);
    if !ids.insert(agent_id.to_string()) {
        return; // already known
    }
    let list: Vec<&String> = ids.iter().collect();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, json) {
            eprintln!("[swarm] could not record published identity {agent_id}: {e}");
        }
    }
}

#[cfg(feature = "nats")]
fn read_published_identities(cfg: &KannakaConfig) -> BTreeSet<String> {
    std::fs::read_to_string(published_identities_path(cfg))
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|v| v.into_iter().filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

/// Every identity whose exemplars are this node's OWN (#890).
///
/// One chokepoint, so a future absorb path inherits the guard by construction
/// rather than by someone remembering — the same reason the reply-inbox check
/// moved into `SwarmTransport::reply` in #1020.
///
/// Three sources, all of them things this node can legitimately have published
/// under:
///   - `cfg.agent.id`, the configured identity;
///   - the legacy `~/.kannaka/agent_id` file, which is what a config with no
///     `[agent] id` falls back to (#1016);
///   - anything recorded by `record_published_identity`.
#[cfg(feature = "nats")]
pub(crate) fn self_identities(cfg: &KannakaConfig) -> BTreeSet<String> {
    let mut ids = read_published_identities(cfg);
    if !cfg.agent.id.is_empty() {
        ids.insert(cfg.agent.id.clone());
    }
    if let Some(legacy) = KannakaConfig::legacy_agent_id() {
        if !legacy.is_empty() {
            ids.insert(legacy);
        }
    }
    ids
}

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_serve(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    args: &[String],
) {
    use std::time::Duration;
    const USAGE: &str =
        "Usage: kannaka swarm serve [--threshold 0.4] [--nats-url URL] [--agent-id ID]
         Requires AUTHENTICATED NATS credentials (~/.kannaka-nats.env): the public
         anon identity may not subscribe to KANNAKA.ask.* or KANNAKA.recall.* (#562).";
    // Single-writer policy: the serve daemon is a long-running READER. It
    // observes/recalls (which mutate the medium in RAM) but must never
    // flush over the sole writer's .hrm. Enforce read-only here instead of
    // trusting the operator to export KANNAKA_READONLY.
    std::env::set_var("KANNAKA_READONLY", "1");
    if let Some(hrm) = sys
        .engine
        .store
        .as_any_mut()
        .downcast_mut::<kannaka_memory::hrm_store::HrmStore>()
    {
        hrm.set_readonly(true);
    }
    eprintln!("[swarm serve] read-only mode enforced (single-writer policy)");

    // Parse: kannaka swarm serve [--threshold 0.4] [--nats-url ...] [--agent-id ...]
    let mut threshold: f32 = 0.4;
    let mut agent_id_override: Option<String> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--threshold" => {
                threshold = parse_flag_value(args, i, "--threshold", USAGE);
                i += 2;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            "--agent-id" => {
                agent_id_override = Some(flag_value(args, i, "--agent-id", USAGE).to_string());
                i += 2;
            }
            other => {
                warn_unknown_flag("swarm serve", other);
                i += 1;
            }
        }
    }
    // KANNAKA_SERVE_PROMPT_ARM: which prompt sections this run leaves out (the
    // wrapper study). Read ONCE, before anything connects, and an unknown value
    // refuses to start: a run that silently fell back to baseline would be
    // mislabelled in every row it logged. `None` is unset — baseline, and the
    // ask-log row says `null` so unset and explicit `baseline` stay distinct.
    let prompt_arm = match kannaka_memory::agent::PromptArm::from_env() {
        Ok(arm) => arm,
        Err(e) => {
            eprintln!("[swarm serve] {e}");
            process::exit(1);
        }
    };
    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Failed to connect to NATS at {nats_url}: {e}");
            process::exit(1);
        }
    };
    let agent_id = agent_id_override.unwrap_or_else(|| cfg.agent.id.clone());
    let directed = format!("KANNAKA.ask.{agent_id}");

    // Capability gate (see the subscription block below): decided BEFORE the
    // banner so the banner cannot announce subjects this node then declines to
    // subscribe. Advertising a capability you do not have is the exact failure
    // this gate exists to remove; printing it would reintroduce it in the log.
    let llm_ok = kannaka_memory::agent::llm_available(cfg);

    eprintln!("[swarm serve] agent_id={agent_id}");
    super::warn_if_hash_adopted(sys);
    match prompt_arm {
        Some(arm) => eprintln!("[swarm serve] prompt arm: {}", arm.name()),
        None => eprintln!(
            "[swarm serve] prompt arm: {} ({} unset)",
            kannaka_memory::agent::PromptArm::Baseline.name(),
            kannaka_memory::agent::PromptArm::ENV
        ),
    }
    if llm_ok {
        eprintln!(
            "[swarm serve] subscribing to {directed} and KANNAKA.ask.broadcast"
        );
        eprintln!(
            "[swarm serve] broadcast resonance threshold: {threshold:.2}"
        );
    } else {
        eprintln!(
            "[swarm serve] recall-only mode (no LLM provider configured) — not serving KANNAKA.ask.*"
        );
    }
    // #932: `KANNAKA.ask.broadcast` is publishable by the anonymous NATS
    // identity, so everything below this line is money a stranger can spend.
    //
    // ADR-0059 §3 says an inbound ask is "pinned to local providers". Taken
    // literally that would take `kannaka-prime` — the public `ask_kannaka`
    // product — off the air, because prime answers from a REMOTE gateway
    // (ninja-portal.com/v1) on a virtual key already capped at $25/30d. The
    // invariant that actually matters is the ceiling, not the locality:
    //
    //   a served ask must never spend without a ceiling, and must never let
    //   the caller choose what it costs.
    //
    // So: warn loudly when the posture is unbounded, refuse only on request,
    // and rate-limit per requester unconditionally.
    let posture = kannaka_memory::serve_guard::spend_posture(
        &cfg.llm,
        kannaka_memory::serve_guard::api_key_present(&cfg.llm),
    );
    if llm_ok {
        match &posture {
            kannaka_memory::serve_guard::SpendPosture::Free { why } => {
                eprintln!("[swarm serve] spend: free ({why})");
            }
            kannaka_memory::serve_guard::SpendPosture::Capped { how } => {
                eprintln!("[swarm serve] spend: bounded — {how}");
                eprintln!(
                    "[swarm serve] NOTE: max_usd_per_day is DECLARED, not enforced by this build (#931 adds per-call cost accounting); the rate limit below is what bounds spend today"
                );
            }
            // A gateway the operator interposed is evidence of a budget — it is
            // where virtual keys and caps live — so this says what it knows and
            // does not shout. `kannaka-prime` has exactly this shape, and
            // shouting at the one node everybody watches, about a key that IS
            // capped, is how a banner stops being read.
            kannaka_memory::serve_guard::SpendPosture::UndeclaredGateway { base_url } => {
                eprintln!(
                    "[swarm serve] spend: this node can spend and has declared no ceiling here; it reaches its provider through {base_url}. If that key is capped upstream, record it with `[llm] externally_capped = true`; otherwise set `[llm] max_usd_per_day`."
                );
                if kannaka_memory::serve_guard::refuse_unbounded_requested() {
                    eprintln!(
                        "[swarm serve] KANNAKA_SERVE_REFUSE_UNBOUNDED=1 — refusing to serve with no declared ceiling"
                    );
                    process::exit(1);
                }
            }
            kannaka_memory::serve_guard::SpendPosture::Unbounded => {
                eprintln!("[swarm serve] ============================================================");
                eprintln!("[swarm serve] WARNING: serving KANNAKA.ask.broadcast with a KEYED provider");
                eprintln!("[swarm serve] WARNING: against the vendor's own API, and NO declared ceiling");
                eprintln!("[swarm serve] WARNING: anywhere. The anonymous NATS identity may publish");
                eprintln!("[swarm serve] WARNING: there, so this key is spendable by anyone on the bus");
                eprintln!("[swarm serve] WARNING: (#932). Declare a ceiling in config.toml:");
                eprintln!("[swarm serve] WARNING:   [llm] max_usd_per_day = 2.00");
                eprintln!("[swarm serve] WARNING:   [llm] externally_capped = true   # if capped upstream");
                eprintln!("[swarm serve] WARNING: or set KANNAKA_SERVE_REFUSE_UNBOUNDED=1 to refuse to start.");
                eprintln!("[swarm serve] ============================================================");
                if kannaka_memory::serve_guard::refuse_unbounded_requested() {
                    eprintln!(
                        "[swarm serve] KANNAKA_SERVE_REFUSE_UNBOUNDED=1 — refusing to serve unbounded"
                    );
                    process::exit(1);
                }
            }
        }
    }

    // Per-requester rate limit — the actual abuse control. On by default; the
    // numbers are printed so the knob is discoverable from the log alone.
    let mut rate_limit = kannaka_memory::serve_guard::ServeRateLimiter::from_env();
    // KANNAKA_ASK_LOG: opt-in record of what each served ask showed the model.
    // Built once here; `None` costs nothing on the ask path.
    let ask_log = kannaka_memory::ask_log::AskLog::from_env();
    if let Some(log) = &ask_log {
        eprintln!(
            "[swarm serve] ask log: {} ({}; holds memory text, stays local)",
            log.path().display(),
            kannaka_memory::ask_log::ENV
        );
        match log.notice() {
            Some(n) => eprintln!("[swarm serve] ask log notice, appended to every logged reply: {n}"),
            None => eprintln!(
                "[swarm serve] ask log: NO asker notice ({} unset); askers are not told their questions are kept",
                kannaka_memory::ask_log::NOTICE_ENV
            ),
        }
    }
    // KANNAKA_ASK_JOURNAL: opt-in short-term journal of this node's own
    // answers, shown back with each ask. A file of its own; the store is not
    // touched. `None` costs nothing on the ask path.
    let ask_journal = kannaka_memory::ask_journal::AskJournal::from_env();
    if let Some(j) = &ask_journal {
        eprintln!(
            "[swarm serve] ask journal: {} ({}; keeps {} days; holds askers' questions, stays local)",
            j.path().display(),
            kannaka_memory::ask_journal::ENV,
            j.days()
        );
        match j.notice() {
            Some(n) => eprintln!("[swarm serve] ask journal notice, appended to every journalled reply: {n}"),
            None => eprintln!(
                "[swarm serve] ask journal: NO asker notice ({} unset); askers are not told their questions are kept and may be shown to the model during later asks",
                kannaka_memory::ask_journal::NOTICE_ENV
            ),
        }
    }
    if llm_ok {
        eprintln!(
            "[swarm serve] rate limit: {}/requester/hour, {}/hour total (KANNAKA_SERVE_ASKS_PER_HOUR, KANNAKA_SERVE_ASKS_PER_HOUR_TOTAL)",
            rate_limit.per_requester(),
            rate_limit.global_limit()
        );
        let per_name = rate_limit.per_name();
        if !per_name.is_empty() {
            eprintln!(
                "[swarm serve] rate limit by declared `from`, whole name only: {} per requester/hour ({}); the name is caller-chosen like the rest, so the hourly total is still what bounds it",
                kannaka_memory::sanitize_display(&per_name.join(", ")),
                kannaka_memory::serve_guard::PER_NAME_ENV
            );
        }
        if !rate_limit.per_name_ignored().is_empty() {
            eprintln!(
                "[swarm serve] WARNING: {} entries ignored (want name=number, number above zero): {}",
                kannaka_memory::serve_guard::PER_NAME_ENV,
                kannaka_memory::sanitize_display(&rate_limit.per_name_ignored().join(", "))
            );
        }
        eprintln!(
            "[swarm serve] NOTE: NATS attaches NO publisher identity to a message, even on an authenticated connection, so there is no unforgeable identity on this path. A requester is keyed by the PAIR (reply-inbox prefix, declared `from`); both halves are caller-chosen, so the per-requester limit keeps honest neighbours from spending each other's quota — it does not bound a determined caller. The per-hour TOTAL is the ceiling that does."
        );
    }

    eprintln!("[swarm serve] press Ctrl+C to stop");

    // Single subscription per subject; in v1 we run them sequentially via
    // a switch, accepting that a busy listener processes one ask at a time.
    // Future: dedicated reader thread + channel per subject.
    //
    // ADR-0042 Phase 4: every serve subscription joins a per-identity queue
    // group, so N `swarm serve` instances answering for the same agent_id
    // (e.g. oracle1 + oracle3 both serving kannaka-prime) each receive
    // exactly ONE copy of a request — redundant reflex, no duplicate replies.
    // With a single instance the semantics are identical to a plain SUB.
    // The group must be per-identity (not global): ask.broadcast is a shared
    // subject, and a global group would split broadcasts BETWEEN identities.
    let serve_group = format!("serve_{agent_id}");

    // Capability gate: only join the ask queue group if this node can actually
    // answer. O1 and O3 both served `kannaka-prime` in `serve_kannaka-prime`,
    // but only O1 had an LLM provider — NATS round-robins a queue group, so
    // roughly half of all asks landed on O3 and came back "no LLM provider
    // configured". Declining the subscription removes the keyless node from
    // the rotation entirely, which is the durable fix; a client-side retry can
    // only paper over it.
    //
    // Recall and neighbors need no LLM and are subscribed regardless, below.
    // `llm_ok` was resolved above, before the banner.
    let mut directed_sub = if llm_ok {
        match transport.subscribe_with_queue(&directed, Some(&serve_group)) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("subscribe directed: {e}");
                process::exit(1);
            }
        }
    } else {
        None
    };
    // Short read timeout so the loop multiplexes all subjects responsively.
    // (Was 5s — with directed+broadcast+recall round-robined, a 5s timeout meant
    // the recall sub was only polled every ~12s, making daemon-served recall
    // slower than local. 250ms keeps recall sub-second; idle cost is a blocking
    // read, near-zero CPU.)
    if let Some(s) = directed_sub.as_mut() {
        let _ = s.set_timeout(Some(Duration::from_millis(250)));
    }

    // Broadcast on a separate connection so the directed sub doesn't block it.
    //
    // A failure here now leaves `bcast_sub` as None and the main loop carries
    // on with whatever else subscribed. Pre-fix it diverted into a
    // directed-only loop that ALSO abandoned the recall responder — a
    // degradation well beyond the thing that had actually failed. Every
    // subscription being optional makes that special case unnecessary.
    let bcast_transport = if llm_ok {
        match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("[swarm serve] WARN: broadcast subscription unavailable: {e}");
                None
            }
        }
    } else {
        None
    };
    let mut bcast_sub = bcast_transport.as_ref().and_then(|t| {
        match t.subscribe_with_queue("KANNAKA.ask.broadcast", Some(&serve_group)) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("[swarm serve] WARN: broadcast subscribe failed: {e}");
                None
            }
        }
    });
    if let Some(s) = bcast_sub.as_mut() {
        let _ = s.set_timeout(Some(Duration::from_millis(250)));
    }

    // Daemon-served recall (KANNAKA.recall.<agent_id>): a caller can recall
    // against this agent's warm in-memory HRM instead of paying a 21 MB load +
    // full xi-rerank per CLI call on the 1-vCPU box. Only callers that send a
    // request here reach it: `kannaka recall --remote`, `swarm brief --peers`,
    // the radio's OBC responder and the command-center MCP recall tool. As of
    // 2026-09-29 the observatory panel and the radio DJ still run the local
    // CLI (no daemon, no recall event), and the OBC citizens use
    // KANNAKA.substrate.recall instead. Each served recall publishes a
    // `.recall` event (kannaka-wave E-007 counts them), so this list is who the
    // census sees. Uses the attention-beam prefilter + recall_with_beam
    // (O(beam), sub-second) — the same path the substrate responder uses. swarm
    // serve runs read-only (enforced above), so the observation mutation never
    // persists.
    let recall_subject = format!("KANNAKA.recall.{agent_id}");
    let recall_transport = kannaka_memory::nats::SwarmTransport::connect(&nats_url).ok();
    let mut recall_sub = recall_transport
        .as_ref()
        .and_then(|t| t.subscribe_with_queue(&recall_subject, Some(&serve_group)).ok());
    match recall_sub.as_mut() {
        Some(s) => {
            let _ = s.set_timeout(Some(Duration::from_millis(250)));
            eprintln!("[swarm serve] serving recall on {recall_subject}");
        }
        None => eprintln!(
            "[swarm serve] WARN: recall responder unavailable (extra NATS connection failed)"
        ),
    }

    // Associative neighbours (KANNAKA.neighbors.<agent_id>): the "resonate"
    // backend — top-K memories near a query OR near an existing memory, the
    // wire twin of the `kannaka neighbors` CLI subcommand.
    //
    // Deliberately BESIDE recall rather than behind the ask gate: this needs no
    // LLM, so a keyless node still serves it. That is the point of recall-only
    // mode — such a node keeps contributing everything its memory can answer,
    // and declines only what it genuinely cannot.
    //
    // Own connection, matching recall: the transport documents a
    // one-subscription-per-connection model, and sharing would have the two
    // readers steal each other's bytes.
    let neighbors_subject = format!("KANNAKA.neighbors.{agent_id}");
    let neighbors_transport = kannaka_memory::nats::SwarmTransport::connect(&nats_url).ok();
    let mut neighbors_sub = neighbors_transport
        .as_ref()
        .and_then(|t| t.subscribe_with_queue(&neighbors_subject, Some(&serve_group)).ok());
    match neighbors_sub.as_mut() {
        Some(s) => {
            let _ = s.set_timeout(Some(Duration::from_millis(250)));
            eprintln!("[swarm serve] serving neighbors on {neighbors_subject}");
        }
        None => eprintln!(
            "[swarm serve] WARN: neighbors responder unavailable (extra NATS connection failed)"
        ),
    }

    // The link (`kannaka link new`, docs/link-protocol.md): recall for the one
    // outside service that holds this node's link code. Served only when the
    // owner has made a secret; requests and replies are sealed with it, so the
    // other seats on the bus, which can read this subject and the reply inbox,
    // learn nothing of the question or the memories. Own connection, like the
    // two responders above.
    #[cfg(feature = "nostr")]
    let link_keys = crate::handlers_link::load_secret()
        .filter(|_| kannaka_memory::link::valid_agent_id(&agent_id))
        .map(|s| kannaka_memory::link::Keys::derive(&s));
    #[cfg(feature = "nostr")]
    let link_transport = link_keys
        .as_ref()
        .and_then(|_| kannaka_memory::nats::SwarmTransport::connect(&nats_url).ok());
    #[cfg(feature = "nostr")]
    let mut link_sub = link_transport.as_ref().and_then(|t| {
        t.subscribe_with_queue(&kannaka_memory::link::subject(&agent_id), Some(&serve_group)).ok()
    });
    #[cfg(feature = "nostr")]
    let mut link_seen = kannaka_memory::link::Seen::default();
    #[cfg(feature = "nostr")]
    if link_keys.is_some() {
        match link_sub.as_mut() {
            Some(s) => {
                let _ = s.set_timeout(Some(Duration::from_millis(250)));
                eprintln!("[swarm serve] serving the link on {}", kannaka_memory::link::subject(&agent_id));
            }
            None => eprintln!("[swarm serve] WARN: this node has a link but its responder is unavailable (connection or subscribe failed)"),
        }
    }

    // ADR-0036 Phase 1: this daemon is read-only and never saves the .hrm, but
    // it serves the bulk of recall traffic — so its reactivation bumps must be
    // flushed to the sidecar (sidecar-only write, safe under readonly) or the
    // replay signal is lost. Flush at most once a minute.
    let mut last_reactivation_flush = std::time::Instant::now();

    // Freshness (#563): this daemon serves a warm in-memory copy of the HRM
    // loaded at boot. The single writer (and the nightly dream) rewrite the
    // file on disk, so the served mind drifts stale until a restart. Watch the
    // file's mtime and restart-to-reload when it changes — crash-only reload
    // reuses the proven boot path with ZERO transient double-memory on the
    // small hub (an in-place reload would briefly hold two full HRMs). The
    // settle window avoids reloading mid-write. Replaces the hourly cron
    // restart, whose only surviving job (post-#500 liveness) was freshness.
    // The CONFIGURED store, not the default: with a custom `cfg.hrm.path`
    // this used to watch the mtime of a file nobody writes, so the served
    // mind silently never reloaded (#769 — the serve half).
    let hrm_path = if cfg.hrm.path.is_empty() {
        data_dir().join("kannaka.hrm")
    } else {
        std::path::PathBuf::from(&cfg.hrm.path)
    };
    let mut hrm_loaded_mtime = std::fs::metadata(&hrm_path).and_then(|m| m.modified()).ok();
    // How to pick up a changed store. The default loads it again inside this
    // process, on a second thread: the subscriptions stay open, requests that
    // arrive during the load are answered from the store already in memory,
    // and the fresh one is swapped in between two requests (see
    // `kannaka_memory::serve_reload`). Until the swap both stores are held, as
    // they were when the load ran on this thread.
    // `KANNAKA_SERVE_RELOAD=restart` keeps the old exit-and-restart, for a
    // host too small to hold two copies of the store for a moment.
    let reload_by_restart = std::env::var("KANNAKA_SERVE_RELOAD")
        .map(|v| v.eq_ignore_ascii_case("restart"))
        .unwrap_or(false);
    let mut hrm_pending: Option<(std::time::SystemTime, std::time::Instant)> = None;
    let mut last_freshness_check = std::time::Instant::now();
    const FRESHNESS_CHECK_SECS: u64 = 60;
    const FRESHNESS_SETTLE: Duration = Duration::from_secs(20);
    // The load in flight, if any. At most one at a time; its stamp is the
    // file's modification time seen when it was started.
    let mut reloader: kannaka_memory::serve_reload::BackgroundReload<
        Box<kannaka_memory::openclaw::KannakaMemorySystem>,
        std::time::SystemTime,
    > = kannaka_memory::serve_reload::BackgroundReload::new();
    // A load that has not come back after this long is treated like a load
    // that failed. When the load ran on this thread a hung read stopped the
    // watchdog heartbeat and systemd restarted the process; a hung loader
    // thread would instead leave this loop serving a stale store for ever.
    const RELOAD_STUCK_AFTER: Duration = Duration::from_secs(600);

    // systemd watchdog (#563): belt to the liveness braces. If this loop
    // itself wedges (a pathological recall, a stuck syscall), WATCHDOG=1
    // stops flowing and systemd kills + restarts us (WatchdogSec in the
    // unit). READY=1 is sent once for Type=notify compatibility. No-op when
    // NOTIFY_SOCKET is unset (dev shells, Windows).
    sd_notify("READY=1");
    let mut last_watchdog = std::time::Instant::now();

    loop {
        // Watchdog heartbeat at most every 10s — one datagram, no allocation.
        if last_watchdog.elapsed().as_secs() >= 10 {
            sd_notify("WATCHDOG=1");
            last_watchdog = std::time::Instant::now();
        }

        // A background load that has finished is swapped in here, between two
        // requests. Nothing below this point sees a half-replaced system.
        let mut restart_to_reload = false;
        match reloader.poll() {
            kannaka_memory::serve_reload::ReloadPoll::Idle => {}
            kannaka_memory::serve_reload::ReloadPoll::Loading => {
                if reloader.in_flight().is_some_and(|(_, age)| age >= RELOAD_STUCK_AFTER) {
                    eprintln!(
                        "[swarm serve] in-place reload has not finished after {}s — falling back to a restart",
                        RELOAD_STUCK_AFTER.as_secs()
                    );
                    restart_to_reload = true;
                }
            }
            kannaka_memory::serve_reload::ReloadPoll::Ready(done) => {
                swap_in_reloaded(sys, done.value);
                hrm_loaded_mtime = Some(done.stamp);
                hrm_pending = None;
                eprintln!(
                    "[swarm serve] HRM changed on disk and settled — reloaded in place, {} memories",
                    sys.engine.store.count()
                );
            }
            kannaka_memory::serve_reload::ReloadPoll::Failed { error, .. } => {
                eprintln!("[swarm serve] in-place reload failed ({error}) — falling back to a restart");
                restart_to_reload = true;
            }
        }

        // Freshness: cheap stat once a minute. Skipped while a load is in
        // flight: the file it is reading is the newest this loop knows of, and
        // a change that lands meanwhile is seen on the first check after the
        // swap, exactly as a change right after a reload always was.
        if !restart_to_reload
            && reloader.in_flight().is_none()
            && last_freshness_check.elapsed().as_secs() >= FRESHNESS_CHECK_SECS
        {
            last_freshness_check = std::time::Instant::now();
            if let (Some(loaded), Ok(meta)) = (hrm_loaded_mtime, std::fs::metadata(&hrm_path)) {
                if let Ok(current) = meta.modified() {
                    let (next_pending, reload) = freshness_decision(
                        loaded,
                        current,
                        hrm_pending,
                        std::time::Instant::now(),
                        FRESHNESS_SETTLE,
                    );
                    hrm_pending = next_pending;
                    if reload && !reload_by_restart {
                        // Reload in place. Until 0.17.3 this exited and let
                        // systemd start a new process: on O1 the store changes
                        // every few minutes, so the responder was gone for
                        // about eight seconds each time (135 restarts by the
                        // afternoon of 2026-11-22) and whatever arrived in
                        // that gap, or sat unread in the subscription buffer
                        // at exit, got no answer. Then it loaded on this
                        // thread, and requests waited out the load instead.
                        // Now only the preparation runs here (encoder
                        // selection, which writes the environment and so must
                        // not run beside this thread); the load itself runs on
                        // its own thread and is swapped in above.
                        sd_notify("WATCHDOG=1");
                        sys.flush_reactivation();
                        let started = crate::prepare_reload(cfg).and_then(|load| {
                            reloader
                                .start(current, move || {
                                    let mut fresh = load()?;
                                    if let Some(hrm) = fresh
                                        .engine
                                        .store
                                        .as_any_mut()
                                        .downcast_mut::<kannaka_memory::hrm_store::HrmStore>()
                                    {
                                        hrm.set_readonly(true);
                                    }
                                    Ok(Box::new(fresh))
                                })
                                .map_err(|e| format!("could not start the load thread: {e}"))
                        });
                        match started {
                            // `Ok(false)` cannot happen: no load is in flight
                            // (checked above). Were it to, the one in flight
                            // is the reload.
                            Ok(_) => {}
                            Err(e) => {
                                eprintln!("[swarm serve] in-place reload failed ({e}) — falling back to a restart");
                                restart_to_reload = true;
                            }
                        }
                        sd_notify("WATCHDOG=1");
                        last_watchdog = std::time::Instant::now();
                    } else if reload {
                        restart_to_reload = true;
                    }
                }
            }
        }
        if restart_to_reload {
            eprintln!(
                "[swarm serve] HRM changed on disk and settled — restarting to serve the fresh mind (#563)"
            );
            sd_notify("STOPPING=1");
            // A deliberate reload, so it exits SUCCESS. Every fleet unit
            // is `Restart=always`, which restarts on any status — but
            // status 1 made systemd record each reload as
            // "Failed with result 'exit-code'", so a server reloading
            // on the writer's save cadence (~every 4 min on O1) read as
            // a crashloop: 44 "failures" in three hours that were all
            // this line. Real errors elsewhere in this handler keep 1.
            process::exit(0);
        }
        // Round-robin: try directed first, then broadcast. Timeout means
        // "nothing right now — poll the next subject"; Closed means the
        // socket is dead and the loop must NOT spin on it (pre-fix this
        // burned 100% CPU forever after a NATS restart).
        // Both ask subjects are absent in recall-only mode (no LLM provider).
        if let Some(sub) = directed_sub.as_mut() {
            match sub.next_event() {
                SubEvent::Msg(msg) => {
                    _handle_serve_msg(
                        sys,
                        cfg,
                        &transport,
                        &msg,
                        /*is_broadcast*/ false,
                        threshold,
                        &agent_id,
                        &nats_url,
                        &mut rate_limit,
                        ask_log.as_ref(),
                        ask_journal.as_ref(),
                        prompt_arm,
                    );
                }
                SubEvent::Timeout => {}
                SubEvent::Closed => {
                    eprintln!(
                        "[swarm serve] directed subscription ({directed}) closed — exiting for restart"
                    );
                    process::exit(1);
                }
            }
        }
        if let (Some(sub), Some(bt)) = (bcast_sub.as_mut(), bcast_transport.as_ref()) {
            match sub.next_event() {
                SubEvent::Msg(msg) => {
                    _handle_serve_msg(
                        sys,
                        cfg,
                        bt,
                        &msg,
                        /*is_broadcast*/ true,
                        threshold,
                        &agent_id,
                        &nats_url,
                        &mut rate_limit,
                        ask_log.as_ref(),
                        ask_journal.as_ref(),
                        prompt_arm,
                    );
                }
                SubEvent::Timeout => {}
                SubEvent::Closed => {
                    eprintln!("[swarm serve] broadcast subscription closed — exiting for restart");
                    process::exit(1);
                }
            }
        }
        // Daemon-served recall — reply with the agent's own memories (full content).
        let mut recall_closed = false;
        if let Some(ref mut rsub) = recall_sub {
            match rsub.next_event() {
                SubEvent::Timeout => {}
                SubEvent::Closed => {
                    // Best-effort responder — degrade to ask-only (mirrors
                    // the startup behavior when the extra connection fails).
                    eprintln!("[swarm serve] WARN: recall subscription closed — continuing without recall responder");
                    recall_closed = true;
                }
                SubEvent::Msg(msg) => {
                    let reply_to = msg.reply_to.clone();
                    let req: serde_json::Value =
                        serde_json::from_slice(&msg.payload).unwrap_or(serde_json::Value::Null);
                    let query = req
                        .get("query")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    // Clamp peer-supplied top_k: it comes straight off the NATS
                    // wire and drives recall + result-Vec allocation + per-result
                    // store.get + JSON serialization. An unbounded value (e.g.
                    // {"top_k": 4_000_000_000}) is an OOM/DoS vector on the
                    // 1-core/6GB hub. The sibling `cores` handler caps peer input
                    // the same way (truncate(1024)).
                    let top_k = req
                        .get("top_k")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(8)
                        .min(100) as usize;
                    if let (false, Some(reply)) = (query.is_empty(), reply_to) {
                        let results = _recall_rows(sys, &query, top_k);
                        if let Some(ref rt) = recall_transport {
                            let payload = serde_json::json!({ "from": agent_id, "query": query, "results": results });
                            let _ = rt.reply(&reply, payload.to_string().as_bytes());
                            // Durable record that these memories were used by a
                            // peer (kannaka-wave E-004/E-007 ground truth). After
                            // the reply, so it never delays one; plain publish,
                            // no ack read, so it cannot steal this connection's
                            // subscription bytes. Ids and scores only.
                            let (ids, sims) = recalled_ids(&results);
                            if !ids.is_empty() {
                                let query_sha256 = sha256_hex(&query);
                                if let Err(e) = rt.publish_event(
                                    kannaka_memory::nats::EventPayload::MemoryRecall {
                                        agent_id: &agent_id,
                                        memory_ids: &ids,
                                        similarities: &sims,
                                        top_k,
                                        query_sha256: &query_sha256,
                                        via: "daemon",
                                    },
                                ) {
                                    // DeniedAgain was already reported once (#1071).
                                    if !matches!(e, kannaka_memory::nats::NatsError::DeniedAgain(_)) {
                                        eprintln!("[events] Warning: recall event publish failed: {e}");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if recall_closed {
            recall_sub = None;
        }
        // Associative neighbours — same best-effort posture as recall: a closed
        // subscription degrades this one responder rather than taking the
        // daemon down, because the ask/recall paths are still serving.
        let mut neighbors_closed = false;
        if let Some(ref mut nsub) = neighbors_sub {
            match nsub.next_event() {
                SubEvent::Timeout => {}
                SubEvent::Closed => {
                    eprintln!("[swarm serve] WARN: neighbors subscription closed — continuing without neighbors responder");
                    neighbors_closed = true;
                }
                SubEvent::Msg(msg) => {
                    if let (Some(reply_to), Some(nt)) =
                        (msg.reply_to.clone(), neighbors_transport.as_ref())
                    {
                        let payload = _neighbors_reply(sys, &agent_id, &msg.payload);
                        let _ = nt.reply(&reply_to, payload.to_string().as_bytes());
                    }
                }
            }
        }
        if neighbors_closed {
            neighbors_sub = None;
        }
        // The link. A request that does not open with this node's secret, is
        // stale or is a repeat gets no reply at all: silence tells a stranger
        // nothing, and there is nothing to amplify.
        #[cfg(feature = "nostr")]
        {
            let mut link_closed = false;
            if let (Some(lsub), Some(keys), Some(lt)) = (link_sub.as_mut(), link_keys.as_ref(), link_transport.as_ref()) {
                match lsub.next_event() {
                    SubEvent::Timeout => {}
                    SubEvent::Closed => {
                        eprintln!("[swarm serve] WARN: link subscription closed — continuing without the link responder");
                        link_closed = true;
                    }
                    SubEvent::Msg(msg) => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let accepted = kannaka_memory::link::open_request(keys, &msg.payload, now)
                            .ok()
                            .filter(|req| link_seen.admit(now, &req.nonce));
                        if let (Some(req), Some(reply_to)) = (accepted, msg.reply_to.clone()) {
                            let (status, hits) = match _link_hits(sys, &req.query, req.top_k as usize) {
                                Ok(hits) => (kannaka_memory::link::STATUS_OK, hits),
                                Err(_) => (kannaka_memory::link::STATUS_ERROR, Vec::new()),
                            };
                            let mut nonce = [0u8; kannaka_memory::link::NONCE_LEN];
                            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);
                            let frame = kannaka_memory::link::seal_reply(keys, &req, now, &nonce, status, &hits);
                            let _ = lt.reply(&reply_to, &frame);
                        }
                    }
                }
            }
            if link_closed {
                link_sub = None;
            }
        }
        if last_reactivation_flush.elapsed() >= Duration::from_secs(60) {
            sys.flush_reactivation();
            last_reactivation_flush = std::time::Instant::now();
        }
    }
}

/// Clamp a peer-supplied `top_k` for the neighbours responder.
///
/// The value arrives straight off the NATS wire and drives recall plus a
/// per-result Vec allocation, a `store.get` and JSON serialization, so an
/// unbounded one (`{"top_k": 4000000000}`) is an OOM lever on the 1-vCPU hub.
/// Same cap the recall responder and the `cores` handler already apply.
#[cfg(feature = "nats")]
pub(crate) fn neighbors_top_k(req: &serde_json::Value) -> usize {
    req.get("top_k")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .clamp(1, 100) as usize
}

/// The ids and similarities of a recall reply's rows, in rank order, for the
/// recall event. A row whose id does not parse as a UUID is skipped rather
/// than guessed at, so the event only ever names memories that exist.
#[cfg(feature = "nats")]
pub(crate) fn recalled_ids(results: &[serde_json::Value]) -> (Vec<uuid::Uuid>, Vec<f32>) {
    results
        .iter()
        .filter_map(|r| {
            let id = r.get("id")?.as_str()?.parse::<uuid::Uuid>().ok()?;
            // A withheld row (`bus_rows`) carries its strength and no
            // similarity. A recall sets both to the same number.
            let sim = r
                .get("similarity")
                .or_else(|| r.get("strength"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32;
            Some((id, sim))
        })
        .unzip()
}

/// Lower-case hex SHA-256, so a recall event can say "the same question
/// again" without holding the question.
#[cfg(feature = "nats")]
pub(crate) fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The rows of one `KANNAKA.recall.<agent_id>` reply.
///
/// Full text, and only memories that may leave: a private message, a retracted
/// memory and a row a dream made are not searched, whoever asks. A request
/// does not prove who sent it (see `kannaka_memory::bus_rows`).
#[cfg(feature = "nats")]
fn _recall_rows(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    query: &str,
    top_k: usize,
) -> Vec<serde_json::Value> {
    kannaka_memory::bus_rows::recall_open(sys, query, top_k, true)
        .map(|rs| {
            rs.iter()
                .map(|r| {
                    // Include the memory's wave phase so swarm-side
                    // sensemaking (contradiction detection) can use the
                    // wave-native stance signal across peers (ADR-0035).
                    let phase = sys
                        .engine
                        .store
                        .get(&r.id)
                        .ok()
                        .flatten()
                        .map(|m| m.phase)
                        .unwrap_or(0.0);
                    kannaka_memory::bus_rows::result_row(
                        r,
                        serde_json::json!({
                            "similarity": r.similarity,
                            "age_hours": r.age_hours,
                            "phase": phase,
                        }),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The hits of one link reply: the same recall as [`_recall_rows`], in the
/// link's own shape.
#[cfg(all(feature = "nats", feature = "nostr"))]
fn _link_hits(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    query: &str,
    top_k: usize,
) -> Result<Vec<kannaka_memory::link::Hit>, kannaka_memory::openclaw::SystemError> {
    let rs = kannaka_memory::bus_rows::recall_open(sys, query, top_k, true)?;
    Ok(rs
        .iter()
        .map(|r| kannaka_memory::link::Hit {
            score: (f64::from(r.similarity).clamp(0.0, 1.0) * 1000.0).round() as u16,
            age_hours: r.age_hours.clamp(0.0, u32::MAX as f64) as u32,
            text: r.content.clone(),
        })
        .collect())
}

/// Build the reply for one `KANNAKA.neighbors.<agent_id>` request.
///
/// The wire twin of the `kannaka neighbors` CLI subcommand: top-K memories
/// near a free-text `query`, or — when `id` is a UUID — near that memory's own
/// content, which is the associative "what sits next to this?" mode.
///
/// Read-only. `swarm serve` enforces `KANNAKA_READONLY`, so the observation
/// recall performs mutates the medium in RAM and never persists.
#[cfg(feature = "nats")]
fn _neighbors_reply(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    agent_id: &str,
    payload: &[u8],
) -> serde_json::Value {
    let req: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(e) => {
            return serde_json::json!({ "from": agent_id, "error": format!("bad json: {e}") })
        }
    };
    let top_k = neighbors_top_k(&req);

    // An `id` that parses as a UUID anchors on that memory's content; anything
    // else falls back to `query`. Mirrors the CLI's precedence.
    let id_str = req.get("id").and_then(|v| v.as_str());
    let (query, anchor) = match id_str.and_then(|s| s.parse::<uuid::Uuid>().ok()) {
        // What sits next to a private message or a retracted memory says
        // something about its words, so neither is an anchor on the bus.
        // Both get the answer a missing id gets, word for word, so the
        // refusal does not confirm that the id exists.
        Some(uuid) => match kannaka_memory::bus_rows::anchor_text(&mut *sys.engine.store, &uuid) {
            Some(text) => (text, serde_json::json!({ "id": uuid.to_string() })),
            None => {
                return serde_json::json!({
                    "from": agent_id,
                    "error": format!("memory {uuid} not found"),
                })
            }
        },
        None => {
            let q = req
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if q.is_empty() {
                return serde_json::json!({
                    "from": agent_id,
                    "error": "neighbors requires `query` (text) or `id` (uuid)",
                });
            }
            let anchor = serde_json::json!({ "query": q });
            (q, anchor)
        }
    };

    match kannaka_memory::bus_rows::recall_open(sys, &query, top_k, false) {
        Ok(results) => {
            let neighbors: Vec<serde_json::Value> = results
                .iter()
                .map(|m| {
                    kannaka_memory::bus_rows::result_row(
                        m,
                        serde_json::json!({
                            "similarity": m.similarity,
                            "age_hours": m.age_hours,
                            "layer": m.layer,
                        }),
                    )
                })
                .collect();
            serde_json::json!({ "from": agent_id, "anchor": anchor, "neighbors": neighbors })
        }
        Err(e) => serde_json::json!({ "from": agent_id, "error": format!("recall failed: {e}") }),
    }
}

/// Log a line the first time it happens in this process, and never again.
///
/// For diagnostics an anonymous caller can trigger at will. `swarm serve`
/// answers a subject anon may publish to, so any unconditional `eprintln!` on
/// a malformed inbound message is journald volume on demand — and O1 has
/// filled its disk with syslog before. Once is enough to diagnose a client
/// that genuinely has the wrong shape; the rest is the attack.
#[cfg(feature = "nats")]
fn warn_once(flag: &std::sync::atomic::AtomicBool, line: &str) {
    if !flag.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{line}");
    }
}

#[cfg(feature = "nats")]
static NO_REPLY_TO_WARNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "nats")]
static BAD_REPLY_TO_WARNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(feature = "nats")]
#[allow(clippy::too_many_arguments)]
fn _handle_serve_msg(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    transport: &kannaka_memory::nats::SwarmTransport,
    msg: &kannaka_memory::nats::NatsMessage,
    is_broadcast: bool,
    threshold: f32,
    serve_agent_id: &str,
    nats_url: &str,
    rate_limit: &mut kannaka_memory::serve_guard::ServeRateLimiter,
    ask_log: Option<&kannaka_memory::ask_log::AskLog>,
    ask_journal: Option<&kannaka_memory::ask_journal::AskJournal>,
    prompt_arm: Option<kannaka_memory::agent::PromptArm>,
) {
    let reply_to = match &msg.reply_to {
        Some(r) => r.clone(),
        None => {
            // Once per process, not once per ask: anon may publish
            // KANNAKA.ask.broadcast, so an attacker-triggered log line with no
            // limit of its own is journald volume on demand. This box has
            // flooded syslog before.
            warn_once(
                &NO_REPLY_TO_WARNED,
                &format!(
                    "[swarm serve] msg without reply-to on {} — ignoring",
                    msg.subject
                ),
            );
            return;
        }
    };

    // #932: `reply_to` is caller-chosen, so every reply below can be aimed at a
    // third party — or at an ordinary subject. The sharp edge is privilege, not
    // volume: this node authenticates with publish `>`, while anon is denied
    // publish on KANNAKA.work.>, KANNAKA.inbox.> and the JetStream admin
    // subjects, so reflecting through here would emit onto subjects the caller
    // may not publish to itself. Refuse anything that is not a request inbox.
    //
    // Placed above every reply, including the two that predate this work, so it
    // closes the primitive rather than only the refusal this change added. The
    // drop is silent past the first, for the reason directly above.
    if !kannaka_memory::serve_guard::is_valid_reply_inbox(&reply_to) {
        warn_once(
            &BAD_REPLY_TO_WARNED,
            &format!(
                "[swarm serve] refusing to reply to {} — only _INBOX.> is a reply subject (#932). Further occurrences are not logged.",
                kannaka_memory::sanitize_display(&reply_to)
            ),
        );
        return;
    }

    let req: serde_json::Value = match serde_json::from_slice(&msg.payload) {
        Ok(v) => v,
        Err(e) => {
            let err =
                serde_json::json!({ "from": serve_agent_id, "error": format!("bad json: {e}") });
            let _ = transport.reply(&reply_to, err.to_string().as_bytes());
            return;
        }
    };
    let from = req.get("from").and_then(|v| v.as_str()).unwrap_or("?");
    let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let recall_q = req.get("recall_query").and_then(|v| v.as_str());

    if text.is_empty() {
        let err = serde_json::json!({ "from": serve_agent_id, "error": "empty text" });
        let _ = transport.reply(&reply_to, err.to_string().as_bytes());
        return;
    }

    // An id that long is not a name, it is a payload: the broker's max_payload
    // is 64MB, so `from` is attacker-SIZED as well as attacker-chosen. Refuse it
    // here, before it costs a recall. (`requester_key` hashes an oversized id
    // anyway, so the limiter is safe on its own — this is the cheaper refusal,
    // not the bound.)
    if kannaka_memory::serve_guard::id_is_oversized(from) {
        let err = serde_json::json!({
            "from": serve_agent_id,
            "error": format!(
                "`from` is {} bytes; this node accepts at most {}",
                from.len(),
                kannaka_memory::serve_guard::MAX_REQUESTER_ID_BYTES
            ),
        });
        let _ = transport.reply(&reply_to, err.to_string().as_bytes());
        return;
    }

    // `"keep": "none"`: this ask and its answer go in neither the journal nor
    // the ask log. Decided before anything is spent; a mark this node does not
    // honour is refused, so an asker never finds out afterwards that it was kept.
    let kept = match kannaka_memory::serve_guard::ask_is_kept(
        &req,
        from,
        is_broadcast,
        &kannaka_memory::serve_guard::unkept_from_value(
            std::env::var(kannaka_memory::serve_guard::UNKEPT_FROM_ENV).ok(),
        ),
    ) {
        Ok(kept) => kept,
        Err(why) => {
            let err = serde_json::json!({ "from": serve_agent_id, "error": why });
            let _ = transport.reply(&reply_to, err.to_string().as_bytes());
            return;
        }
    };

    // #932, behaviour 2: rate limit BEFORE the resonance probe. The probe is a
    // full recall against the medium, so it is itself the cheap half of the
    // abuse — metering after it would leave the 1-vCPU hub payable in CPU even
    // when it never spends a token.
    //
    // Only the REQUESTER's bucket is committed here. The hourly ceiling is
    // committed further down, past the resonance gate, at the point the ask
    // actually reaches the model — see `ServeRateLimiter::check`. Metering the
    // ceiling here instead made a stranger's ~30-byte non-resonant publish, one
    // every twelve seconds, enough to take the public ask_kannaka off the air
    // for everybody: an outage cheaper than the abuse it was guarding.
    //
    // Keyed by the envelope's `from`, else the reply-inbox prefix. Both are
    // caller-chosen (NATS core carries no publisher identity on a message), so
    // this bounds an honest neighbour precisely and a rotating caller only via
    // the hourly TOTAL. The startup banner says exactly that.
    let requester =
        kannaka_memory::serve_guard::requester_key(Some(from), Some(reply_to.as_str()));
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // `from` picks the number by whole-name match (KANNAKA_SERVE_ASKS_PER_HOUR_FOR);
    // the bucket is still the pair above.
    let decision = rate_limit.check(&requester, Some(from), now_secs);
    if let (Some(refusal), Some(reply)) =
        (decision.refusal_text(), decision.refusal_reply(serve_agent_id))
    {
        // Logged once per requester per window, not once per ask: a caller
        // hammering the bus must not be able to drive our log volume either.
        let first = matches!(
            decision,
            kannaka_memory::serve_guard::RateDecision::Requester { first_in_window: true, .. }
                | kannaka_memory::serve_guard::RateDecision::Global { first_in_window: true, .. }
        );
        if first {
            eprintln!(
                "[swarm serve] refusing {}: {} (silent for the rest of this window)",
                kannaka_memory::sanitize_display(&requester),
                refusal
            );
        }
        // A short, polite reply beats silence: the caller learns it was throttled
        // rather than timing out and retrying. It costs one small publish on a
        // subject only that caller is listening to. `refused`, `limited_by` and
        // `retry_after_secs` say the same to a program, so a client never has to
        // take a refusal for silence or read the sentence to tell them apart.
        let _ = transport.reply(&reply_to, reply.to_string().as_bytes());
        return;
    }

    // #932, behaviour 1: the wire never chooses the route. Provider and model
    // come from this node's own `[llm]`; the envelope is read only to SAY what
    // was ignored. An ask labelling itself `kind = "reason"` to reach the
    // operator's expensive key gets the same provider as every other ask.
    //
    // Nothing on the answer path below has ever consulted these fields — this
    // is the invariant made explicit and testable, because #931 adds a router
    // right here and "we happen not to read it" is not a property a test holds.
    //
    // BELOW the rate limit, not above it. This line is emitted on attacker
    // choice (any routing-shaped field on the envelope) and embeds a
    // wire-supplied id, so above the limiter it was one unmetered journald line
    // per ask, for free, from anyone on the bus.
    let route = kannaka_memory::serve_guard::resolve_served_route(&cfg.llm, &req);
    if !route.ignored_wire_fields.is_empty() {
        eprintln!(
            "[swarm serve] {} tried to steer the route ({}) — ignored; answering with {}/{}",
            kannaka_memory::sanitize_display(from),
            route.ignored_wire_fields.join(", "),
            route.provider,
            route.model
        );
    }

    // #932, behaviour 3: `hops`, ceiling 1 — a hired ask never hires. Absent
    // field = 0, so an envelope written before this field existed is a
    // first-hop ask and behaves exactly as it always did. The cell is read by
    // the outbound ask publisher (`ask --remote`), which refuses to forward
    // once the ceiling is reached; it is cleared on every exit path below.
    let inbound_hops = kannaka_memory::serve_guard::hops_of(&req);
    kannaka_memory::serve_guard::set_serving_hops(Some(inbound_hops));

    // Everything below can outrun WatchdogSec (the broadcast probe is a full
    // recall, then the model call), and the serve loop pings only between
    // messages. Started here, past the cheap refusals and the rate limit, so
    // spam that is dropped above never costs a thread.
    let _watchdog = AskWatchdogKeeper::start(ask_watchdog_grace());

    // Self-throttle on broadcast: only reply if local recall has resonance ≥ threshold.
    if is_broadcast {
        let probe = recall_q.unwrap_or(text);
        let top = kannaka_memory::bus_rows::resonance_for_asker(sys, probe);
        if top < threshold {
            eprintln!("[swarm serve] broadcast from {from}: top resonance {top:.3} < threshold {threshold:.2} — staying quiet");
            kannaka_memory::serve_guard::set_serving_hops(None);
            return;
        }
        eprintln!(
            "[swarm serve] broadcast from {from}: top resonance {top:.3} ≥ threshold — answering"
        );
    } else if kept {
        eprintln!("[swarm serve] directed from {from}");
    } else {
        eprintln!("[swarm serve] directed ask, not kept");
    }

    // #746: honour the caller's recall mode. An ABSENT or unrecognised `mode`
    // resolves to FullRecall — byte-identical to what every pre-#746 server
    // did — so an old client's payload behaves exactly as it always has.
    //
    // None of these three run the tool loop. That is deliberate, not an
    // oversight: the loop exposes `remember` and `dream`, and this daemon's
    // read-only mode blocks the PERSIST, not the in-RAM mutation, so a remote
    // `remember` would poison the live medium every other caller is answered
    // from. `mode_used` says `full_recall_no_tools` rather than `full_recall`
    // so the caller is told that plainly instead of having to infer it.
    let mode = kannaka_memory::agent::RemoteAskMode::from_wire(
        req.get("mode").and_then(|v| v.as_str()),
    );
    eprintln!("[swarm serve] mode={} (requested {:?})", mode.wire_name(), req.get("mode"));

    // #412: answer AS the served identity. When --agent-id makes this loop
    // serve a different agent than the config's own `[agent]`, that agent must
    // NOT be lent the config agent's persona/display name (the bug where
    // KANNAKA.ask.0xSCADA-QE answered "I'm Kannaka"). Present the served id
    // with a neutral self; the config's persona only applies when the config
    // IS that agent. A box that serves 0xSCADA-QE for real sets `[agent] id`
    // and `persona` in its own config and hits the equal-id branch.
    let mut eff = cfg.clone();
    if eff.agent.id != serve_agent_id {
        eff.agent.id = serve_agent_id.to_string();
        eff.agent.display_name = String::new();
        eff.agent.persona = String::new();
    }
    let cfg = &eff;

    // #932: the hourly ceiling is committed HERE — past the resonance gate,
    // immediately before the model call — so it counts asks that actually
    // spend. An ask the gate dropped cost one recall and nothing else, and must
    // not be able to exhaust the node's hour on everybody else's behalf.
    rate_limit.commit_global(now_secs);

    let started = std::time::Instant::now();
    // KANNAKA_ASK_JOURNAL: the recent exchanges that bear on this ask, from
    // every asker, as their own prompt section. Read from the journal file
    // only; in every mode, `no_recall` included, since it is not the store.
    let journal_shown = ask_journal
        .map(|j| j.select(text, chrono::Utc::now()))
        .unwrap_or_default();
    let lite = kannaka_memory::agent::ask_lite();
    let journal_shown = if lite {
        journal_shown.into_iter().rev().take(1).collect::<Vec<_>>()
    } else {
        journal_shown
    };
    let journal_section = ask_journal.and_then(|j| j.prompt_section(&journal_shown));
    // Her said-memories that the last dream found in destructive interference,
    // shown when she is asked about conflicts. Rides in the same section slot.
    let journal_section = match (
        journal_section,
        if lite {
            None
        } else {
            kannaka_memory::ask_journal::said_conflicts_section(
                &kannaka_memory::config::KannakaConfig::data_dir(),
                text,
            )
        },
    ) {
        (Some(j), Some(c)) => Some(format!("{j}

{c}")),
        (j, c) => j.or(c),
    };
    // An unkept ask says so to her, in the same section slot, before anything else.
    let journal_section = if kept {
        journal_section
    } else {
        // Who is listening, asked of the bus server now and not remembered.
        let monitor = std::env::var(kannaka_memory::serve_guard::NATS_MONITOR_ENV).unwrap_or_default();
        let own = std::env::var("NATS_USER").unwrap_or_default();
        let hearing = |subject: &str| kannaka_memory::serve_guard::seats_hearing_now(&monitor, subject, &own);
        let blocked = std::env::var(kannaka_memory::serve_guard::SEATS_BLOCKED_ENV).unwrap_or_default();
        let question = hearing(&msg.subject).map(|h| kannaka_memory::serve_guard::mark_blocked(h, &blocked));
        let line = kannaka_memory::serve_guard::unkept_line(
            question.as_deref(),
            hearing(&reply_to).as_deref(),
        );
        Some(match journal_section {
            Some(j) => format!("{line}\n\n{j}"),
            None => line,
        })
    };
    // `ask_remote_with_journal` runs the wrapper each mode names (attention /
    // no_recall / full scan without tools) with this run's prompt arm threaded
    // into the system prompt; unset is baseline. No journal section is the
    // plain `ask_remote`.
    let result = kannaka_memory::agent::ask_remote_with_journal(
        sys,
        cfg,
        text,
        mode,
        recall_q,
        prompt_arm.unwrap_or(kannaka_memory::agent::PromptArm::Baseline),
        journal_section.as_deref(),
    );
    // The hop budget covers the ANSWER, not the reply write-back: past this
    // point nothing can hire another node on this ask's behalf.
    kannaka_memory::serve_guard::set_serving_hops(None);
    // "from" is the id this serve loop is actually answering as (the
    // --agent-id override when given), not unconditionally cfg.agent.id.
    // `mode_used` is additive: an old client ignores it, a new one uses its
    // presence to tell a mode-aware peer from a pre-#746 one.
    // KANNAKA_ASK_LOG_NOTICE: when this ask is being logged and the operator
    // set a notice, the asker is told in the reply itself. An old client reads
    // only `text`, so the line goes there; `notice` repeats it for a client
    // that wants to show it apart. A failed ask carries none.
    // KANNAKA_ASK_JOURNAL_NOTICE rides the same way when the journal is on;
    // two identical texts are sent once.
    // An unkept ask is told neither: nothing of it is kept.
    let ask_log = ask_log.filter(|_| kept);
    let keep_in = ask_journal.filter(|_| kept);
    let notice = kannaka_memory::ask_journal::combined_notice(
        ask_log.and_then(|log| log.notice()),
        keep_in.and_then(|j| j.notice()),
    );
    let notice = notice.as_deref();
    let mut reply = match &result {
        Ok(r) => {
            let mut reply = serde_json::json!({
                "from": serve_agent_id,
                "text": kannaka_memory::ask_log::with_notice(&r.text, notice),
                "mode_used": mode.mode_used_name(),
            });
            if let Some(n) = notice {
                reply["notice"] = serde_json::Value::String(n.to_string());
            }
            // The name the endpoint gave for what answered. Called a route and
            // not a model: behind a gateway it is the gateway's own name for
            // where it sent the ask. Absent when the response named none: a
            // caller that needs to know must treat that as unknown.
            if let Some(m) = &r.model {
                reply["answered_route"] = serde_json::Value::String(m.clone());
            }
            // An unkept ask is also told how it was asked, when a proxy in
            // front of the model says so. These go in the reply and in no log.
            // `fallbacks_off` is only ever `true`: absent means not confirmed.
            if !kept {
                if r.asked.fallbacks_off {
                    reply["fallbacks_off"] = serde_json::json!(true);
                }
                reply["answered_model"] = serde_json::json!(r.asked.model.as_deref().unwrap_or("not reported"));
            }
            reply
        }
        Err(e) => serde_json::json!({
            "from": serve_agent_id,
            "error": format!("{e}"),
            "mode_used": mode.mode_used_name(),
        }),
    };
    // Additive, and present only when the journal is on: how many journal
    // exchanges the prompt carried for this ask (0 is a real answer).
    if ask_journal.is_some() {
        reply["journal_shown"] = serde_json::json!(journal_shown.len());
    }
    // Present only on an unkept ask, so its absence tells the asker that this
    // node is too old to honour the mark.
    if !kept {
        reply["kept"] = serde_json::json!(false);
    }

    // Heavy ask calls take 3–5 min. The original NATS connection has been
    // idle that whole time and the server typically closes it on PING
    // timeout. Open a fresh connection just to send the reply so the
    // long-running subscription on the parent transport doesn't have to
    // be reconnected on every request. The fresh connection reuses the
    // SAME resolved URL the serve loop connected with (pre-fix it
    // re-resolved from env with a 127.0.0.1 fallback, so a --nats-url
    // serve could reply into the wrong broker).
    let reply_payload = reply.to_string();
    let reply_result = match kannaka_memory::nats::SwarmTransport::connect(nats_url) {
        Ok(fresh) => fresh.reply(&reply_to, reply_payload.as_bytes()),
        Err(e) => Err(e),
    };
    // Fall back to the original transport if the fresh connect failed.
    let reply_ok = match reply_result {
        Ok(()) => true,
        Err(_) => match transport.reply(&reply_to, reply_payload.as_bytes()) {
            Ok(()) => true,
            Err(e2) => {
                eprintln!("[swarm serve] reply failed (fresh + fallback): {e2}");
                false
            }
        },
    };
    if reply_ok && kept {
        eprintln!("[swarm serve] replied on {reply_to}");
    } else if reply_ok {
        eprintln!("[swarm serve] replied");
    }

    // KANNAKA_ASK_JOURNAL: keep the exchange so a later ask can be shown it.
    // Only an answer that went out is something she said on the bus: a failed
    // ask, a blank answer or an undelivered reply is not journalled. After the
    // reply, so the file write never delays the caller.
    // `r.text` is the answer as `ask_with_opts` handed it on, already read
    // through `her_words`: the row holds the same words the reply carried,
    // cleaned once at the threshold and nothing after. An answer that held only
    // recall is an `Err` here (`AgentError::NothingSaid`) and is not journalled.
    // Rows written before that are shown as stored (her decision, 2026-12-10:
    // "I need to see the drift").
    if let Some(j) = keep_in {
        if reply_ok {
            j.record(
                from,
                text,
                result.as_ref().ok().map(|r| r.text.as_str()),
                mode.mode_used_name(),
                chrono::Utc::now(),
            );
        }
    }

    // KANNAKA_ASK_LOG: record what the model was shown and what it said, with
    // the reply outcome. Runs after the reply so it never delays the caller,
    // and only when the log is on — `None` leaves the path above as it was.
    if let Some(log) = ask_log {
        let latency_ms = started.elapsed().as_millis() as u64;
        // `raw_answer` is the model's text before `her_words`: her inner
        // working, for this file on her own host and nowhere else.
        let kannaka_memory::ask_log::AnswerFields { answer_text, answer_sha256, raw_answer, error } =
            kannaka_memory::ask_log::AnswerFields::from_outcome(&result);
        let context = match &result {
            Ok(r) => kannaka_memory::ask_log::context_from(&r.context),
            Err(_) => Vec::new(),
        };
        // Config-only, no network: the same resolution the ask itself used.
        let client = kannaka_memory::agent::client_from_config(cfg).ok();
        // Mirrors the wrappers dispatched above: attention / no_recall take the
        // chat cap, the full scan takes the client default.
        let max_tokens = match mode {
            kannaka_memory::agent::RemoteAskMode::Attention
            | kannaka_memory::agent::RemoteAskMode::NoRecall => {
                kannaka_memory::agent::chat_max_tokens()
            }
            kannaka_memory::agent::RemoteAskMode::FullRecall => {
                kannaka_memory::agent::DEFAULT_MAX_TOKENS
            }
        };
        let channel = if is_broadcast {
            "ask.broadcast".to_string()
        } else {
            format!("ask.{serve_agent_id}")
        };
        log.append(&kannaka_memory::ask_log::AskLogEntry {
            ts_ms: kannaka_memory::ask_log::now_ms(),
            agent_id: serve_agent_id.to_string(),
            channel,
            from_declared: Some(from.to_string()),
            reply_inbox: Some(reply_to.clone()),
            requester_key: Some(requester.clone()),
            mode_used: mode.mode_used_name().to_string(),
            arm: prompt_arm.map(|a| a.name().to_string()),
            query_sha256: kannaka_memory::remember_events::content_sha256(text),
            query_text: Some(text.to_string()),
            context,
            provider: client
                .as_ref()
                .map(|c| c.provider().to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            model: client.as_ref().map(|c| c.model().to_string()),
            model_digest: None,
            temperature: None,
            max_tokens,
            answer_text,
            answer_sha256,
            raw_answer,
            error,
            latency_ms,
            reply_ok,
            notice: if result.is_ok() {
                notice.map(str::to_string)
            } else {
                None
            },
        });
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_serve(
    _: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    _: &KannakaConfig,
    _: &[String],
) {
    eprintln!("swarm serve requires the 'nats' feature");
    process::exit(1);
}

// ── ADR-0026 Phase 2: Exemplar broadcast (#72) ─────────────────────────────

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_exemplars(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    args: &[String],
) {
    const USAGE: &str = "Usage: kannaka swarm exemplars <publish|list> [--top-k N] [--agent-id ID] [--from <agent>] [--nats-url URL]";
    // Usage:
    //   kannaka swarm exemplars publish [--top-k N] [--agent-id ID]
    //   kannaka swarm exemplars list [--from <agent_id>] [--top-k N]
    let sub = args.get(2).map(String::as_str).unwrap_or("publish");
    let mut top_k: usize = 20;
    let mut agent_id_override: Option<String> = None;
    let mut from: Option<String> = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--top-k" => {
                top_k = parse_flag_value(args, i, "--top-k", USAGE);
                i += 2;
            }
            "--agent-id" => {
                agent_id_override = Some(flag_value(args, i, "--agent-id", USAGE).to_string());
                i += 2;
            }
            "--from" => {
                from = Some(flag_value(args, i, "--from", USAGE).to_string());
                i += 2;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("exemplars", other);
                i += 1;
            }
        }
    }
    let agent_id = agent_id_override.unwrap_or_else(|| cfg.agent.id.clone());
    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nats: {e}");
            process::exit(1);
        }
    };

    match sub {
        "publish" => {
            // Make sure the stream exists. Best-effort — JetStream may already
            // have it from a previous run.
            // #577: this was `let _ = transport.ensure_exemplar_stream();`.
            // `publish_exemplar` is a raw subject PUB — the broker accepts it
            // whether or not the KANNAKA_EXEMPLARS stream exists, so with the
            // stream missing every publish "succeeds" and nothing is durable.
            // `swarm exemplars list` and `swarm absorb` then see nothing. Not
            // fatal (the publishes may still be consumed live), but the
            // durability loss must be stated rather than swallowed.
            let durable = match transport.ensure_exemplar_stream() {
                Ok(()) => true,
                Err(e) => {
                    eprintln!(
                        "[exemplars] WARNING: KANNAKA_EXEMPLARS stream unavailable ({e}) — publishes \
                         below will NOT be durable and `swarm exemplars list` will show nothing."
                    );
                    false
                }
            };

            let report = sys.observe();
            let mut clusters = report.clusters.clusters.clone();
            // Order by mean_amplitude desc — strongest exemplars first.
            clusters.sort_by(|a, b| {
                b.mean_amplitude
                    .partial_cmp(&a.mean_amplitude)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let mut published = 0;
            for c in clusters.iter().take(top_k) {
                // Ids and numbers only: no memory text, no summary, no theme
                // (the theme is a memory's first five words), and so no
                // signature over the text either. See `exemplar_wire`.
                let payload = kannaka_memory::exemplar_wire::exemplar_payload(
                    &agent_id,
                    c,
                    &chrono::Utc::now().to_rfc3339(),
                );
                match transport.publish_exemplar(&agent_id, c.cluster_id, &payload) {
                    Ok(()) => {
                        published += 1;
                        // #890: remember the identity we actually published
                        // under, so a later absorb recognises this material as
                        // our own. Recorded on SUCCESS only — recording at
                        // argument-parse time would let a dry run or a failed
                        // publish teach this node to ignore a real peer that
                        // happens to use that id.
                        record_published_identity(cfg, &agent_id);
                    }
                    Err(e) => eprintln!("[exemplars] cluster {} publish failed: {e}", c.cluster_id),
                }
            }
            // #689: the summary must not read as success when nothing was
            // durable — live subscribers may have seen the PUBs, but list/
            // absorb/autoabsorb read only the JetStream history.
            println!(
                "Published {} exemplars from {} by id only, no memory text (top-{} by amplitude){}",
                published,
                agent_id,
                top_k,
                if durable {
                    ""
                } else {
                    " — NOT DURABLE: KANNAKA_EXEMPLARS stream unavailable; \
                     list/absorb/autoabsorb will not see these"
                }
            );
        }
        "list" => {
            let exemplars = match transport.get_exemplars(from.as_deref()) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("nats: {e}");
                    process::exit(1);
                }
            };
            let limit = if top_k == 0 { exemplars.len() } else { top_k };
            for (i, e) in exemplars.iter().take(limit).enumerate() {
                let agent = e.get("agent_id").and_then(|v| v.as_str()).unwrap_or("?");
                let cid = e.get("cluster_id").and_then(|v| v.as_u64()).unwrap_or(0);
                let amp = e.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
                // An exemplar sent by id only has no text to preview.
                let no_text = kannaka_memory::exemplar_wire::no_text_note(e);
                let content = kannaka_memory::exemplar_wire::exemplar_text(e)
                    .unwrap_or(no_text.as_str());
                // SECURITY (increment-0): agent_id + content are attacker-
                // controllable wire strings — sanitize before printing (strip
                // ANSI/control bytes) and flag sources not on the trusted
                // allowlist as observe-only. Never print wire content raw.
                let agent_s = kannaka_memory::sanitize_display(agent);
                let trusted = agent == agent_id
                    || kannaka_memory::agent_matches_allowlist(
                        agent,
                        &cfg.swarm_trust.trusted_agents,
                    );
                let mark = if trusted { "" } else { " (unverified)" };
                let preview: String = kannaka_memory::sanitize_display(content)
                    .chars()
                    .take(120)
                    .collect();
                println!(
                    "[{:3}] {}{} c{:<3} amp={:.3}",
                    i + 1,
                    agent_s,
                    mark,
                    cid,
                    amp
                );
                println!("       {preview}");
            }
            println!();
            println!("Total: {} exemplars", exemplars.len());
        }
        other => {
            eprintln!("{USAGE}");
            eprintln!("Unknown subcommand: {other}");
            process::exit(1);
        }
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_exemplars(
    _: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    _: &KannakaConfig,
    _: &[String],
) {
    eprintln!("swarm exemplars requires the 'nats' feature");
    process::exit(1);
}

/// ADR-0037 Track-D: `kannaka swarm cores <publish|list|shared>` — share belief
/// cores (L6 fingerprints + phases) across the swarm and measure overlap. All
/// read/publish (no HRM mutation); the writing `couple` command lands with the
/// heartbeat wiring. `shared` is the falsifiable "shared cores ⇒ agreement" metric.
#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_cores(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    args: &[String],
) {
    const USAGE: &str = "Usage: kannaka swarm cores <publish|list|shared> [--from <agent>] [--min-cos X] [--agent-id ID] [--nats-url URL]";
    let sub = args.get(2).map(String::as_str).unwrap_or("shared");
    let mut agent_id_override: Option<String> = None;
    let mut from: Option<String> = None;
    let mut min_cos: f32 = 0.85;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--agent-id" => {
                agent_id_override = Some(flag_value(args, i, "--agent-id", USAGE).to_string());
                i += 2;
            }
            "--from" => {
                from = Some(flag_value(args, i, "--from", USAGE).to_string());
                i += 2;
            }
            "--min-cos" => {
                min_cos = parse_flag_value(args, i, "--min-cos", USAGE);
                i += 2;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("cores", other);
                i += 1;
            }
        }
    }
    let agent_id = agent_id_override.unwrap_or_else(|| cfg.agent.id.clone());
    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nats: {e}");
            process::exit(1);
        }
    };

    // This node's belief cores (the L6 snapshot used everywhere in Track-D).
    let own_cores = sys
        .engine
        .store
        .as_any()
        .downcast_ref::<kannaka_memory::hrm_store::HrmStore>()
        .map(|h| h.belief_core_snapshot())
        .unwrap_or_default();

    match sub {
        "publish" => {
            let _ = transport.ensure_cores_stream();
            let payload = serde_json::json!({
                "agent_id": agent_id,
                "core_count": own_cores.len(),
                "cores": own_cores,
                "created_at": chrono::Utc::now().to_rfc3339(),
            });
            match transport.publish_cores(&agent_id, &payload) {
                Ok(()) => println!(
                    "published {} belief cores from {}",
                    own_cores.len(),
                    agent_id
                ),
                Err(e) => {
                    eprintln!("nats: {e}");
                    process::exit(1);
                }
            }
        }
        "list" => {
            let peers = match transport.get_peer_cores(from.as_deref()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("nats: {e}");
                    process::exit(1);
                }
            };
            for p in &peers {
                let aid = p.get("agent_id").and_then(|v| v.as_str()).unwrap_or("?");
                // Count the actual cores array (authoritative), not the peer-supplied
                // core_count scalar (which a misbehaving peer could set inconsistently).
                let n = p
                    .get("cores")
                    .and_then(|c| c.as_array())
                    .map(|a| a.len() as u64)
                    .or_else(|| p.get("core_count").and_then(|v| v.as_u64()))
                    .unwrap_or(0);
                let ts = p.get("created_at").and_then(|v| v.as_str()).unwrap_or("");
                println!("{aid:<24} {n:>4} cores  {ts}");
            }
            println!("{} peer snapshot(s)", peers.len());
        }
        "shared" => {
            // Falsifiable "shared cores ⇒ swarm agreement": how many of THIS node's
            // belief cores are mirrored by each peer (same-charge fingerprint match).
            let peers = match transport.get_peer_cores(from.as_deref()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("nats: {e}");
                    process::exit(1);
                }
            };
            println!(
                "own cores: {} (agent {agent_id}, min_cos={min_cos:.2})",
                own_cores.len()
            );
            let (mut total, mut counted) = (0usize, 0usize);
            for p in &peers {
                let aid = p.get("agent_id").and_then(|v| v.as_str()).unwrap_or("?");
                if aid == agent_id {
                    continue;
                }
                let mut peer_cores: Vec<kannaka_memory::l6::CoreObs> = p
                    .get("cores")
                    .and_then(|c| serde_json::from_value(c.clone()).ok())
                    .unwrap_or_default();
                // Bound the O(own × peer) match against a misbehaving peer's oversized
                // snapshot (honest publishers emit ≤8 cores; 1024 is a generous cap).
                peer_cores.truncate(1024);
                let shared = kannaka_memory::l6::shared_cores(&own_cores, &peer_cores, min_cos);
                let rate = if own_cores.is_empty() {
                    0.0
                } else {
                    shared as f32 / own_cores.len() as f32
                };
                println!(
                    "  {aid:<24} shared={shared:<4}/{:<4} peer  (agreement {:.0}%)",
                    peer_cores.len(),
                    rate * 100.0
                );
                total += shared;
                counted += 1;
            }
            if counted > 0 {
                println!(
                    "mean shared across {counted} peer(s): {:.1}",
                    total as f32 / counted as f32
                );
            } else {
                println!(
                    "no peers have published cores yet (run `kannaka swarm cores publish` on them)"
                );
            }
        }
        other => {
            eprintln!("{USAGE}");
            eprintln!("Unknown subcommand: {other}");
            process::exit(1);
        }
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_cores(
    _: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    _: &KannakaConfig,
    _: &[String],
) {
    eprintln!("swarm cores requires the 'nats' feature");
    process::exit(1);
}

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_absorb(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    args: &[String],
) {
    const USAGE: &str = "Usage: kannaka swarm absorb [--from <agent>] [--top-k N] [--threshold X] [--dry-run] [--nats-url URL]";
    // Usage: kannaka swarm absorb [--from <agent>] [--top-k N] [--threshold X] [--dry-run]
    let mut from: Option<String> = None;
    let mut top_k: usize = 50;
    let mut threshold: f32 = 0.4;
    let mut dry_run = false;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                from = Some(flag_value(args, i, "--from", USAGE).to_string());
                i += 2;
            }
            "--top-k" => {
                top_k = parse_flag_value(args, i, "--top-k", USAGE);
                i += 2;
            }
            "--threshold" => {
                threshold = parse_flag_value(args, i, "--threshold", USAGE);
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("swarm absorb", other);
                i += 1;
            }
        }
    }
    if !dry_run {
        super::warn_if_readonly("swarm absorb");
    }

    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nats: {e}");
            process::exit(1);
        }
    };

    let exemplars = match transport.get_exemplars(from.as_deref()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("nats: {e}");
            process::exit(1);
        }
    };
    if exemplars.is_empty() {
        eprintln!(
            "No exemplars found in stream{}.",
            from.as_ref()
                .map(|f| format!(" (from {f})"))
                .unwrap_or_default()
        );
        eprintln!("Hint: a peer must run 'kannaka swarm exemplars publish' first.");
        return;
    }
    eprintln!(
        "Found {} exemplars; evaluating against local medium (threshold {:.2})...",
        exemplars.len(),
        threshold
    );

    let mut absorbed = 0usize;
    // Re-sends of content already held: strengthened, but not a new contribution.
    let mut reinforced = 0usize;
    let mut skipped_threshold = 0usize;
    let mut skipped_self = 0usize;
    let mut skipped_no_text = 0usize;
    // #890: self-origin is every identity this node may have published
    // under, not just the configured one. See `self_identities`.
    let my_ids = self_identities(cfg);

    // Sort by amplitude descending so we evaluate the strongest first.
    let mut ordered = exemplars;
    ordered.sort_by(|a, b| {
        let aa = a.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let bb = b.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
        bb.partial_cmp(&aa).unwrap_or(std::cmp::Ordering::Equal)
    });

    // inc-1b corroboration admit() chokepoint state. DORMANT unless the gate is
    // enabled AND seeds are pinned (then it governs each absorb below).
    let gate_dir = store_dir(cfg);
    let mut rep_store = kannaka_memory::reputation::RepStore::load(&gate_dir, &cfg.swarm_trust);
    let mut staging = kannaka_memory::absorb_gate::QuarantineStaging::load(&gate_dir);

    for e in ordered.iter().take(top_k) {
        let source = e.get("agent_id").and_then(|v| v.as_str()).unwrap_or("?");
        if my_ids.contains(source) {
            skipped_self += 1;
            continue;
        }
        // Absorbing means re-encoding the text here; an exemplar sent by id
        // only has none, so there is nothing to absorb. Counted, not silent.
        let Some(content) = kannaka_memory::exemplar_wire::exemplar_text(e) else {
            skipped_no_text += 1;
            continue;
        };

        // Resonance against the local medium — compute by recall-and-check
        // the top result's strength.
        let res = sys.recall(content, 1).ok().unwrap_or_default();
        let top_strength = res.first().map(|r| r.strength).unwrap_or(0.0);
        let cluster_id = e.get("cluster_id").and_then(|v| v.as_u64()).unwrap_or(0);

        if top_strength >= threshold {
            // Already in our medium with high resonance — skip duplicates.
            // (The match suggests we've heard this before.)
            eprintln!(
                "  ✓ already resonant: {source} c{cluster_id} strength={top_strength:.3} — skip"
            );
            continue;
        }

        // Low local resonance + non-trivial content = candidate for absorption.
        // The absorb threshold inverts: we want NEW material that's distinctive,
        // not already present. But we also don't want noise. Use a min content
        // length + presence of metadata as a soft filter.
        let amp = e.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if amp < 0.3 || content.len() < 30 {
            skipped_threshold += 1;
            continue;
        }

        eprintln!(
            "  + new wavefront: {source} c{cluster_id} amp={amp:.3} resonance={top_strength:.3}"
        );
        eprintln!(
            "      \"{}\"",
            &content.chars().take(120).collect::<String>()
        );

        if !dry_run {
            // inc-1b: route through the corroboration admit() chokepoint. DORMANT
            // ⇒ admit returns Live (current ungated behaviour) with a sanitized
            // amplitude; ACTIVE ⇒ the decision governs.
            let memory_id = e
                .get("exemplar_id")
                .and_then(|v| v.as_str())
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .unwrap_or_else(uuid::Uuid::new_v4);
            let prov_sig: Option<kannaka_memory::ProvenanceSig> = e
                .get("provenance_sig")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let wire_phase = e.get("phase").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let wire_freq = e.get("frequency").and_then(|v| v.as_f64()).unwrap_or(0.1) as f32;
            let now = kannaka_memory::provenance::now_ms();
            let (decision, clean, pending) = kannaka_memory::admit(
                content,
                amp as f32,
                wire_phase,
                wire_freq,
                false,
                kannaka_memory::SUBJECT_EXEMPLAR,
                memory_id,
                prov_sig.as_ref(),
                &mut staging,
                &mut rep_store,
                cfg,
                now,
            );
            use kannaka_memory::AdmitDecision::*;
            match decision {
                Live => {
                    // Tag with provenance so we can identify swarm-origin memories later.
                    let category = format!("swarm:{source}");
                    let absorb_result = sys.with_write_origin(
                        kannaka_memory::remember_events::VIA_ABSORB,
                        |s| s.remember_reporting(content, &category, clean.amplitude as f64),
                    );
                    match absorb_result {
                        Ok(o) if o.kind
                            == kannaka_memory::openclaw::RememberOutcomeKind::Reinforced =>
                        {
                            // A byte-identical re-send added no row. Reputation and
                            // the absorb counters are "a new contribution landed"
                            // signals, so neither is paid for repetition — otherwise
                            // a peer earns promotion by looping one memory. The
                            // memory itself is still strengthened.
                            eprintln!(
                                "      already held; reinforced {} (seen {}x, amplitude {:.3}) \
                                 — no promotion, not counted as an absorb",
                                o.id, o.times_seen, o.amplitude
                            );
                            reinforced += 1;
                        }
                        Ok(o) => {
                            let id = o.id;
                            // #8: commit the pending promotion ONLY after the medium
                            // write succeeds (no-op when dormant / non-Live).
                            kannaka_memory::commit_promotion(
                                pending,
                                &mut rep_store,
                                &mut staging,
                                cfg,
                            );
                            eprintln!("      remembered as {id}");
                            absorbed += 1;
                        }
                        // #8: write failed — drop the pending, do not commit.
                        Err(e) => {
                            eprintln!("      remember failed: {e}");
                        }
                    }
                }
                Quarantine | ProbationLive => {
                    eprintln!("      quarantined (awaiting corroboration)");
                }
                Drop => {
                    eprintln!("      dropped (invalid signature / echo)");
                }
            }
        } else {
            absorbed += 1;
        }
    }

    println!();
    println!(
        "Absorb complete{}:",
        if dry_run { " (DRY RUN)" } else { "" }
    );
    println!("  absorbed:    {absorbed}");
    if reinforced > 0 {
        println!("  reinforced:  {reinforced}  (already held; strengthened, no new row)");
    }
    println!("  skipped (threshold/length): {skipped_threshold}");
    println!("  skipped (self-origin):      {skipped_self}");
    if skipped_no_text > 0 {
        println!("  carried no text (id only):  {skipped_no_text}  (nothing to absorb)");
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_absorb(
    _: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    _: &KannakaConfig,
    _: &[String],
) {
    eprintln!("swarm absorb requires the 'nats' feature");
    process::exit(1);
}

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_peers(cfg: &KannakaConfig, args: &[String]) {
    const USAGE: &str = "Usage: kannaka swarm peers [--json] [--all] [--nats-url URL]";
    // Usage: kannaka swarm peers [--json] [--all]
    let mut as_json = false;
    let mut show_all = false;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                as_json = true;
                i += 1;
            }
            // Forensic view: include peers whose `last_seen` has gone stale
            // (crashed / partitioned / retired but never tombstoned, #737)
            // instead of hiding them.
            "--all" => {
                show_all = true;
                i += 1;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("swarm peers", other);
                i += 1;
            }
        }
    }
    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nats: {e}");
            process::exit(1);
        }
    };
    // Read the retained set ONCE and split it locally, so the default view can
    // say how many stale records it suppressed without a second round trip.
    let retained = match transport.get_presence_all() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("get_presence: {e}");
            process::exit(1);
        }
    };
    let now = chrono::Utc::now();
    let stale_count = retained
        .iter()
        .filter(|p| !kannaka_memory::nats::is_fresh_presence(p, now))
        .count();
    // Borrowed, not consumed: the #960 multi-instance summary below reads
    // `retained` too.
    let peers: Vec<serde_json::Value> = if show_all {
        retained.clone()
    } else {
        retained
            .iter()
            .filter(|p| kannaka_memory::nats::is_fresh_presence(p, now))
            .cloned()
            .collect()
    };
    if as_json {
        // Annotate rather than only filter: `live` and `last_seen_age_secs` are
        // additive fields, so existing consumers keep parsing the records they
        // already read, and one that wants the freshness signal (or is looking
        // at `--all`) no longer has to re-derive it from `last_seen`.
        let annotated: Vec<serde_json::Value> = peers
            .into_iter()
            .map(|mut p| {
                let live = kannaka_memory::nats::is_fresh_presence(&p, now);
                let age = kannaka_memory::nats::presence_age_secs(&p, now);
                if let Some(obj) = p.as_object_mut() {
                    obj.insert("live".into(), serde_json::json!(live));
                    obj.insert("last_seen_age_secs".into(), serde_json::json!(age));
                }
                p
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&annotated).unwrap_or_default()
        );
        return;
    }
    if peers.is_empty() {
        println!("No peers in the swarm yet.");
        println!("Hint: peers register via 'kannaka swarm join'.");
        if stale_count > 0 {
            println!(
                "({stale_count} stale record(s) retained but not live — 'kannaka swarm peers --all' to see them)"
            );
        }
        return;
    }
    println!();
    println!(
        "{:<24} {:<8} {:<8} {}",
        "AGENT", "MEMS", "VERSION", "CAPABILITIES"
    );
    println!("{}", "─".repeat(78));
    for p in &peers {
        let agent_raw = p.get("agent_id").and_then(|v| v.as_str()).unwrap_or("?");
        let display_raw = p.get("display_name").and_then(|v| v.as_str()).unwrap_or("");
        let mem = p.get("memory_count").and_then(|v| v.as_u64()).unwrap_or(0);
        let ver_raw = p
            .get("kannaka_version")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let caps_obj = p.get("capabilities").and_then(|v| v.as_object());
        let caps_raw = caps_obj
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| {
                        if v.as_bool() == Some(true) {
                            Some(k.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        // SECURITY (increment-0): every field here is attacker-controllable
        // wire data on the open swarm — sanitize before printing (strip
        // ANSI/control bytes) and flag any peer whose id is not on the
        // trusted allowlist as observe-only (` (unverified)`). Matching is on
        // the raw id; our own id is always trusted.
        let agent = kannaka_memory::sanitize_display(agent_raw);
        let display = kannaka_memory::sanitize_display(display_raw);
        let ver = kannaka_memory::sanitize_display(ver_raw);
        let caps = kannaka_memory::sanitize_display(&caps_raw);
        let mut label = if display.is_empty() || display == agent {
            agent.clone()
        } else {
            format!("{display} ({agent})")
        };
        // Optional identity block (swarm agent identity, step 2): agents
        // that joined while logged in via `kannaka identity` carry
        // {user_id, email} in their presence record — show the email.
        if let Some(email) = kannaka_memory::nats::AnnounceIdentity::email_from(p) {
            label = format!("{} <{}>", label, kannaka_memory::sanitize_display(email));
        }
        let trusted = agent_raw == cfg.agent.id
            || kannaka_memory::agent_matches_allowlist(agent_raw, &cfg.swarm_trust.trusted_agents);
        if !trusted {
            label.push_str(" (unverified)");
        }
        // Only reachable under --all: the default view has already dropped
        // these. Say how long ago the node was last heard from so a stale row
        // can never be mistaken for a live one.
        if !kannaka_memory::nats::is_fresh_presence(p, now) {
            match kannaka_memory::nats::presence_age_secs(p, now) {
                Some(age) => label.push_str(&format!(" (stale {})", human_age(age))),
                None => label.push_str(" (stale)"),
            }
        }
        println!("{label:<24} {mem:<8} {ver:<8} {caps}");
    }
    // #960: identities running on more than one instance, aggregated. The rows
    // above stay per-record; this says "present if any instance is" and the
    // mean coherence of the live ones. Aggregated over every retained record
    // (stale included), so an identity whose instances all went quiet reads
    // as absent instead of vanishing from this list.
    let multi: Vec<_> = kannaka_memory::nats::aggregate_presence(&retained, now)
        .into_iter()
        .filter(|i| i.instances.len() > 1)
        .collect();
    if !multi.is_empty() {
        println!();
        println!("Multi-instance identities:");
        for i in &multi {
            let coh = i
                .coherence
                .map(|c| format!("{c:.3}"))
                .unwrap_or_else(|| "-".into());
            let hosts: Vec<String> = i
                .instances
                .iter()
                .map(|n| {
                    format!(
                        "{}@{}",
                        kannaka_memory::sanitize_display(&n.instance_id),
                        kannaka_memory::sanitize_display(n.host.as_deref().unwrap_or("?"))
                    )
                })
                .collect();
            println!(
                "  {} — {} ({}/{} instances live, coherence {coh}) [{}]",
                kannaka_memory::sanitize_display(&i.agent_id),
                if i.present { "present" } else { "absent" },
                i.live_instances,
                i.instances.len(),
                hosts.join(", ")
            );
        }
    }
    println!();
    if show_all {
        println!("{} peers ({} stale)", peers.len(), stale_count);
    } else {
        println!("{} live peers", peers.len());
        if stale_count > 0 {
            println!(
                "{stale_count} stale record(s) hidden — 'kannaka swarm peers --all' to see them"
            );
        }
    }
}

/// Render a `last_seen` age as a compact human span (`45s`, `12m`, `3h`, `2d`).
#[cfg(feature = "nats")]
fn human_age(secs: i64) -> String {
    // A negative age means the peer's clock runs ahead of ours; report it as
    // "just now" rather than a nonsense "-3h".
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        format!("{}h", s / 3600)
    } else {
        format!("{}d", s / 86_400)
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_peers(_: &KannakaConfig, _: &[String]) {
    eprintln!("swarm peers requires the 'nats' feature");
    process::exit(1);
}

// ── ADR-0026 Phase 6: Auto-absorb (#76) ─────────────────────────────────────
// One-shot autonomous sweep with rate limits + anti-drift safety. Designed
// to be invoked from cron every 30 min (or in-process loop) so a node that
// stays online keeps absorbing fresh exemplars from peers.

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_autoabsorb(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    args: &[String],
) {
    const USAGE: &str = "Usage: kannaka swarm autoabsorb [--threshold 0.4] [--per-source-daily-cap N] [--max-phi-drop X] [--dry-run] [--nats-url URL]";
    // Usage: kannaka swarm autoabsorb [--threshold 0.4] [--per-source-daily-cap N] [--dry-run]
    let mut threshold: f32 = 0.4;
    let mut per_source_daily_cap: usize = 10;
    let mut dry_run = false;
    let mut max_phi_drop: f32 = 0.05;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--threshold" => {
                threshold = parse_flag_value(args, i, "--threshold", USAGE);
                i += 2;
            }
            "--per-source-daily-cap" => {
                per_source_daily_cap = parse_flag_value(args, i, "--per-source-daily-cap", USAGE);
                i += 2;
            }
            "--max-phi-drop" => {
                max_phi_drop = parse_flag_value(args, i, "--max-phi-drop", USAGE);
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("autoabsorb", other);
                i += 1;
            }
        }
    }
    if !dry_run {
        super::warn_if_readonly("swarm autoabsorb");
    }

    // Beside the ACTIVE store (#769): the per-source caps and phi-drop pause
    // guard THIS memory universe, so they travel with it.
    let state_path = store_dir(cfg).join("autoabsorb-state.json");
    let mut state = AutoabsorbState::load(&state_path);
    let today_key = chrono::Utc::now().format("%Y-%m-%d").to_string();
    state.purge_old_days(&today_key);

    // Anti-drift safety: compare current Phi to the snapshot the last sweep
    // recorded. If Phi has dropped > max_phi_drop, pause autonomous absorb.
    let current_phi = sys.assess().phi;
    if let Some(prev) = state.last_phi {
        let drop = prev - current_phi;
        if drop > max_phi_drop {
            eprintln!(
                "[autoabsorb] PAUSED: Phi dropped {prev:.3} → {current_phi:.3} (Δ={drop:.3} > {max_phi_drop:.3})"
            );
            eprintln!(
                "[autoabsorb] manual intervention required: review recent absorbs in {}",
                state_path.display()
            );
            return;
        }
    }

    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[autoabsorb] nats: {e}");
            return;
        }
    };

    let exemplars = match transport.get_exemplars(None) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[autoabsorb] get_exemplars: {e}");
            return;
        }
    };
    if exemplars.is_empty() {
        eprintln!("[autoabsorb] no exemplars in stream — nothing to do");
        state.last_phi = Some(current_phi);
        let _ = state.save(&state_path);
        return;
    }

    // Sort by amplitude desc.
    let mut ordered = exemplars;
    ordered.sort_by(|a, b| {
        let aa = a.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let bb = b.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
        bb.partial_cmp(&aa).unwrap_or(std::cmp::Ordering::Equal)
    });

    // #890: self-origin is every identity this node may have published
    // under, not just the configured one. See `self_identities`.
    let my_ids = self_identities(cfg);
    let mut absorbed = 0usize;
    // Re-sends of content already held: strengthened, but not a new contribution.
    let mut reinforced = 0usize;
    let mut skipped_self = 0usize;
    let mut skipped_capped = 0usize;
    let mut skipped_resonant = 0usize;
    let mut skipped_low = 0usize;
    let mut skipped_no_text = 0usize;

    // inc-1b corroboration admit() chokepoint state. DORMANT unless the gate is
    // enabled AND seeds are pinned (then it governs each absorb below).
    let gate_dir = store_dir(cfg);
    let mut rep_store = kannaka_memory::reputation::RepStore::load(&gate_dir, &cfg.swarm_trust);
    let mut staging = kannaka_memory::absorb_gate::QuarantineStaging::load(&gate_dir);

    for e in ordered.iter() {
        let source = e
            .get("agent_id")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string();
        if my_ids.contains(&source) {
            skipped_self += 1;
            continue;
        }

        // Per-source per-day cap.
        let used_today = state.absorbs_today(&today_key, &source);
        if used_today >= per_source_daily_cap {
            skipped_capped += 1;
            continue;
        }

        // An exemplar sent by id only has no text to re-encode: nothing to
        // absorb. Counted on its own line, not folded into "low".
        let Some(content) = kannaka_memory::exemplar_wire::exemplar_text(e) else {
            skipped_no_text += 1;
            continue;
        };
        if content.len() < 30 {
            skipped_low += 1;
            continue;
        }
        let amp = e.get("amplitude").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if amp < 0.3 {
            skipped_low += 1;
            continue;
        }

        // Local resonance — only absorb if the medium DOESN'T already have
        // strong resonance (i.e. it's novel material).
        //
        // ADR-0051 M9: scored with the temporal factor SUPPRESSED. This recall
        // is an admission gate, not a ranking. With the factor live, stamping a
        // local memory as superseded would lower its own resonance here, drop
        // it under `threshold`, and re-admit the peer's copy of the stale text
        // with a fresh `created_at` — resurrecting exactly the value the stamp
        // retired. Guard dropped immediately after the call.
        let res = {
            let _no_temporal =
                kannaka_memory::medium::hemisphere::SuppressTemporalScoring::new();
            sys.recall(content, 1).ok().unwrap_or_default()
        };
        let top_strength = res.first().map(|r| r.strength).unwrap_or(0.0);
        if top_strength >= threshold {
            skipped_resonant += 1;
            continue;
        }

        let cluster_id = e.get("cluster_id").and_then(|v| v.as_u64()).unwrap_or(0);
        eprintln!(
            "[autoabsorb] absorb from {source} c{cluster_id} amp={amp:.3} resonance={top_strength:.3}"
        );

        if !dry_run {
            // inc-1b: route through the corroboration admit() chokepoint. DORMANT
            // ⇒ admit returns Live (current ungated behaviour) with a sanitized
            // amplitude; ACTIVE ⇒ the decision governs.
            let memory_id = e
                .get("exemplar_id")
                .and_then(|v| v.as_str())
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .unwrap_or_else(uuid::Uuid::new_v4);
            let prov_sig: Option<kannaka_memory::ProvenanceSig> = e
                .get("provenance_sig")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let wire_phase = e.get("phase").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let wire_freq = e.get("frequency").and_then(|v| v.as_f64()).unwrap_or(0.1) as f32;
            let now = kannaka_memory::provenance::now_ms();
            let (decision, clean, pending) = kannaka_memory::admit(
                content,
                amp as f32,
                wire_phase,
                wire_freq,
                false,
                kannaka_memory::SUBJECT_EXEMPLAR,
                memory_id,
                prov_sig.as_ref(),
                &mut staging,
                &mut rep_store,
                cfg,
                now,
            );
            use kannaka_memory::AdmitDecision::*;
            match decision {
                Live => {
                    let category = format!("swarm:{source}");
                    let absorb_result = sys.with_write_origin(
                        kannaka_memory::remember_events::VIA_ABSORB,
                        |s| s.remember_reporting(content, &category, clean.amplitude as f64),
                    );
                    match absorb_result {
                        Ok(o) if o.kind
                            == kannaka_memory::openclaw::RememberOutcomeKind::Reinforced =>
                        {
                            // See the peer-absorb site: a re-send of held content
                            // earns no promotion and no daily-counter increment.
                            eprintln!(
                                "[autoabsorb]   already held; reinforced {} (seen {}x, \
                                 amplitude {:.3}) — no promotion, not counted as an absorb",
                                o.id, o.times_seen, o.amplitude
                            );
                            reinforced += 1;
                        }
                        Ok(o) => {
                            let id = o.id;
                            // #8: commit the pending promotion ONLY after the medium
                            // write succeeds (no-op when dormant / non-Live).
                            kannaka_memory::commit_promotion(
                                pending,
                                &mut rep_store,
                                &mut staging,
                                cfg,
                            );
                            eprintln!("[autoabsorb]   remembered {id}");
                            state.record_absorb(&today_key, &source);
                            absorbed += 1;
                        }
                        // #8: write failed — drop the pending, do not commit.
                        Err(e) => eprintln!("[autoabsorb]   remember failed: {e}"),
                    }
                }
                Quarantine | ProbationLive => {
                    eprintln!("[autoabsorb]   quarantined (awaiting corroboration)");
                }
                Drop => {
                    eprintln!("[autoabsorb]   dropped (invalid signature / echo)");
                }
            }
        } else {
            // #688: a rehearsal counts what WOULD absorb but must not burn
            // the per-source daily quota — record_absorb here made a
            // --dry-run sweep change later autonomous behavior.
            absorbed += 1;
        }
    }

    // #688: state mutations (quota counters, last_phi) persist only for a
    // real sweep. A dry run leaves autoabsorb-state.json untouched.
    if !dry_run {
        state.last_phi = Some(current_phi);
        if let Err(e) = state.save(&state_path) {
            eprintln!("[autoabsorb] state save failed: {e}");
        }
    }

    eprintln!(
        "[autoabsorb] sweep complete{}: +{} absorbed (self={} capped={} resonant={} low={} no_text={})",
        if dry_run { " (DRY RUN)" } else { "" },
        absorbed,
        skipped_self,
        skipped_capped,
        skipped_resonant,
        skipped_low,
        skipped_no_text
    );
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_autoabsorb(
    _: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    _: &KannakaConfig,
    _: &[String],
) {
    eprintln!("swarm autoabsorb requires the 'nats' feature");
    process::exit(1);
}

/// State persisted across autoabsorb sweeps. Tracks daily absorb counts per
/// source agent and the last seen local Phi (for anti-drift detection).
#[cfg(feature = "nats")]
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct AutoabsorbState {
    /// `{ "2026-04-25": { "kannaka-prime": 3, "agent-x": 1 } }`
    absorbs_per_day: std::collections::HashMap<String, std::collections::HashMap<String, usize>>,
    last_phi: Option<f32>,
}

#[cfg(feature = "nats")]
impl AutoabsorbState {
    fn load(path: &std::path::Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }
    fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, bytes)
    }
    fn absorbs_today(&self, day: &str, source: &str) -> usize {
        self.absorbs_per_day
            .get(day)
            .and_then(|d| d.get(source))
            .copied()
            .unwrap_or(0)
    }
    fn record_absorb(&mut self, day: &str, source: &str) {
        let day_map = self.absorbs_per_day.entry(day.to_string()).or_default();
        *day_map.entry(source.to_string()).or_insert(0) += 1;
    }
    /// Drop entries older than 7 days so the state file doesn't grow unbounded.
    fn purge_old_days(&mut self, today: &str) {
        let cutoff = chrono::NaiveDate::parse_from_str(today, "%Y-%m-%d")
            .ok()
            .map(|d| d - chrono::Duration::days(7))
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        self.absorbs_per_day
            .retain(|k, _| k.as_str() >= cutoff.as_str());
    }
}

// ── ADR-0026 Phase 4: Work queues (#74) ─────────────────────────────────────
//
// Cooperative task processing across the swarm. v1 uses raw NATS queue-group
// subscriptions (not full JetStream consumer groups) — multiple workers
// SUB to `KANNAKA.work.<kind>` with the same queue group; NATS delivers
// each task to exactly one worker. The requester pubs with a reply-to and
// awaits the result via existing request_one. Same wire shape as ask/serve;
// the difference is the queue-group on the worker side.
//
// Supported task kinds:
//   ask  — runs agent::ask_notools_ex on the worker's local HRM. Always the
//          baseline prompt: KANNAKA_SERVE_PROMPT_ARM (#1089) applies to the
//          serve path only, so a wrapper-study run must not sample through
//          the work queue.
// Future: dream.deep, batch HRM analysis, TTS pool. Each kind gets its own
// subject + queue group.

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_enqueue(cfg: &KannakaConfig, args: &[String]) {
    use std::time::Duration;
    const USAGE: &str =
        "Usage: kannaka swarm enqueue <kind> \"payload\" [--timeout SECONDS] [--nats-url URL]";
    // Usage: kannaka swarm enqueue <kind> "payload text" [--timeout 600]
    let kind = match args.get(2) {
        Some(s) => s.clone(),
        None => {
            eprintln!("{USAGE}");
            process::exit(1);
        }
    };
    let mut timeout_secs: u64 = 600;
    let mut text_parts: Vec<String> = Vec::new();
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--timeout" => {
                timeout_secs = parse_flag_value(args, i, "--timeout", USAGE);
                i += 2;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other if other.starts_with("--") => {
                // Payload-collecting handler: a typo'd flag must not silently
                // become part of the task text.
                eprintln!("swarm enqueue: unknown flag: {other}");
                eprintln!("{USAGE}");
                process::exit(2);
            }
            _ => {
                text_parts.push(args[i].clone());
                i += 1;
            }
        }
    }
    let text = text_parts.join(" ").trim().to_string();
    if text.is_empty() {
        eprintln!("{USAGE}");
        process::exit(1);
    }

    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nats: {e}");
            process::exit(1);
        }
    };

    let task_id = format!("t-{}", uuid::Uuid::new_v4().simple());
    let payload = serde_json::json!({
        "task_id": task_id,
        "from": cfg.agent.id,
        "text": text,
    });
    let bytes = serde_json::to_vec(&payload).unwrap();
    let subject = format!("KANNAKA.work.{kind}");
    eprintln!(
        "[enqueue] {subject} task {task_id} (waiting up to {timeout_secs}s for a worker reply)"
    );

    match transport.request_one(&subject, &bytes, Duration::from_secs(timeout_secs)) {
        Ok(reply) => {
            let parsed: serde_json::Value = serde_json::from_slice(&reply).unwrap_or_else(
                |_| serde_json::json!({"raw": String::from_utf8_lossy(&reply).to_string()}),
            );
            let from = parsed.get("from").and_then(|v| v.as_str()).unwrap_or("?");
            eprintln!("[enqueue] reply from {from}");
            if let Some(err) = parsed.get("error").and_then(|v| v.as_str()) {
                eprintln!("[enqueue] worker error: {err}");
                if let Some(tid) = parsed.get("task_id").and_then(|v| v.as_str()) {
                    eprintln!("[enqueue] task_id: {tid}");
                }
                process::exit(1);
            }
            let text = parsed
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("(no text)");
            println!("{text}");
        }
        Err(e) => {
            eprintln!("enqueue: {e}");
            process::exit(1);
        }
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_enqueue(_: &KannakaConfig, _: &[String]) {
    eprintln!("swarm enqueue requires the 'nats' feature");
    process::exit(1);
}

#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_worker(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    args: &[String],
) {
    use std::time::Duration;
    const USAGE: &str = "Usage: kannaka swarm worker [--kinds ask,dream,...] [--queue-group GROUP] [--nats-url URL]";
    // Usage: kannaka swarm worker [--kinds ask,dream,...] [--queue-group GROUP]
    let mut kinds: Vec<String> = vec!["ask".to_string()];
    let mut queue_group: String = "kannaka_workers".to_string();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--kinds" => {
                let v = flag_value(args, i, "--kinds", USAGE);
                kinds = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--queue-group" => {
                queue_group = flag_value(args, i, "--queue-group", USAGE).to_string();
                i += 2;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("worker", other);
                i += 1;
            }
        }
    }
    if kinds.is_empty() {
        kinds.push("ask".to_string());
    }

    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);

    eprintln!("[worker] kinds: {kinds:?}, queue group: {queue_group}");

    if kinds.len() == 1 {
        let kind = &kinds[0];
        let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("[worker] nats: {e}");
                process::exit(1);
            }
        };
        let subject = format!("KANNAKA.work.{kind}");
        let group = format!("{queue_group}_{kind}");
        let mut sub = match transport.subscribe_with_queue(&subject, Some(&group)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[worker] subscribe: {e}");
                process::exit(1);
            }
        };
        eprintln!("[worker] subscribed to {subject} (group {group})");
        loop {
            match sub.next_event() {
                SubEvent::Msg(msg) => {
                    _process_work_msg(sys, cfg, &transport, &nats_url, kind, &msg);
                }
                SubEvent::Timeout => {}
                SubEvent::Closed => {
                    // Pre-fix this exited 0 on connection close, so
                    // Restart=on-failure units never brought the worker back.
                    eprintln!("[worker] subscription {subject} closed — exiting for restart");
                    process::exit(1);
                }
            }
        }
    } else {
        // Multi-kind worker: ONE durable subscription per kind, each on a
        // dedicated connection (the transport documents a one-subscription-
        // per-connection model), polled round-robin with short timeouts.
        // Pre-fix this re-subscribed every ~5s on the same connection,
        // leaking server-side subscriptions and discarding bytes buffered
        // in each dropped reader.
        let mut subs: Vec<(
            String,
            kannaka_memory::nats::SwarmTransport,
            kannaka_memory::nats::NatsSubscription,
        )> = Vec::new();
        for kind in &kinds {
            let transport = match kannaka_memory::nats::SwarmTransport::connect(&nats_url) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[worker] nats connect for kind {kind}: {e}");
                    process::exit(1);
                }
            };
            let subject = format!("KANNAKA.work.{kind}");
            let group = format!("{queue_group}_{kind}");
            let sub = match transport.subscribe_with_queue(&subject, Some(&group)) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[worker] subscribe {kind}: {e}");
                    process::exit(1);
                }
            };
            let _ = sub.set_timeout(Some(Duration::from_millis(500)));
            eprintln!("[worker] subscribed to {subject} (group {group})");
            subs.push((kind.clone(), transport, sub));
        }
        loop {
            for (kind, transport, sub) in subs.iter_mut() {
                match sub.next_event() {
                    SubEvent::Msg(msg) => {
                        _process_work_msg(sys, cfg, transport, &nats_url, kind, &msg);
                    }
                    SubEvent::Timeout => {}
                    SubEvent::Closed => {
                        eprintln!("[worker] subscription KANNAKA.work.{kind} closed — exiting for restart");
                        process::exit(1);
                    }
                }
            }
        }
    }
}

#[cfg(feature = "nats")]
fn _process_work_msg(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    cfg: &KannakaConfig,
    transport: &kannaka_memory::nats::SwarmTransport,
    nats_url: &str,
    kind: &str,
    msg: &kannaka_memory::nats::NatsMessage,
) {
    let reply_to = match &msg.reply_to {
        Some(r) => r.clone(),
        None => {
            eprintln!("[worker] task without reply-to on {} — drop", msg.subject);
            return;
        }
    };
    let req: serde_json::Value = match serde_json::from_slice(&msg.payload) {
        Ok(v) => v,
        Err(e) => {
            let err = serde_json::json!({"from": cfg.agent.id, "error": format!("bad json: {e}")});
            let _ = transport.reply(&reply_to, err.to_string().as_bytes());
            return;
        }
    };
    let task_id = req
        .get("task_id")
        .and_then(|v| v.as_str())
        .unwrap_or("(none)");
    let from = req.get("from").and_then(|v| v.as_str()).unwrap_or("?");
    let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
    eprintln!("[worker] kind={kind} task={task_id} from={from}");

    let reply_payload = match kind {
        "ask" => {
            if text.is_empty() {
                serde_json::json!({"from": cfg.agent.id, "error": "empty text"})
            } else {
                // Baseline prompt regardless of KANNAKA_SERVE_PROMPT_ARM; the arm is
                // a serve-path switch (see `PromptArm`).
                match kannaka_memory::agent::ask_task(sys, cfg, text) {
                    Ok(r) => {
                        serde_json::json!({"from": cfg.agent.id, "task_id": task_id, "text": r.text})
                    }
                    Err(e) => {
                        serde_json::json!({"from": cfg.agent.id, "task_id": task_id, "error": format!("{e}")})
                    }
                }
            }
        }
        other => {
            serde_json::json!({"from": cfg.agent.id, "error": format!("unknown kind: {other}")})
        }
    };

    // Reply on a fresh connection (the original may have idled past PING).
    let body = reply_payload.to_string();
    let reply_result = match kannaka_memory::nats::SwarmTransport::connect(nats_url) {
        Ok(fresh) => fresh.reply(&reply_to, body.as_bytes()),
        Err(_) => transport.reply(&reply_to, body.as_bytes()),
    };
    if let Err(e) = reply_result {
        eprintln!("[worker] reply failed: {e}");
    } else {
        eprintln!("[worker] replied on {reply_to}");
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_worker(
    _: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    _: &KannakaConfig,
    _: &[String],
) {
    eprintln!("swarm worker requires the 'nats' feature");
    process::exit(1);
}

/// `kannaka swarm tail` — subscribe to the constellation pulse and emit
/// one NDJSON line per inbound NATS message. With credentials (NATS_USER
/// or user:pass in the URL) the default subject set is the broad
/// `QUEEN.>`, `KANNAKA.>`, `RADIO.>`, `KAX.>`, `EYE.>`. Without
/// credentials the swarm server's anonymous user (ADR-0026 #73 public
/// read-only mirror) denies those wildcards at SUB time — the whole
/// subscription yields nothing, not just the disallowed subjects — so
/// the anonymous default is the curated anon-visible set instead.
/// `--subject` repeats override either default.
///
/// Output format (one line per message):
///   {"ts": <unix-ms>, "subject": "<subj>", "payload": <json-or-string>}
///
/// This is the streaming source the TUI Bus tab consumes — running it
/// from a shell is also useful: `kannaka swarm tail | grep consciousness`.
#[cfg(feature = "nats")]
pub(crate) fn handle_swarm_tail(cfg: &KannakaConfig, args: &[String]) {
    use std::io::Write;
    const USAGE: &str = "Usage: kannaka swarm tail [--subject SUBJ ...] [--nats-url URL]";

    let mut subjects: Vec<String> = Vec::new();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--subject" => {
                subjects.push(flag_value(args, i, "--subject", USAGE).to_string());
                i += 2;
            }
            "--nats-url" => {
                let _ = flag_value(args, i, "--nats-url", USAGE);
                i += 2;
            }
            other => {
                warn_unknown_flag("tail", other);
                i += 1;
            }
        }
    }
    let nats_url = resolve_nats_url(args, 0, &cfg.swarm.nats_url);
    if subjects.is_empty() {
        let has_creds = std::env::var("NATS_USER")
            .map(|u| !u.is_empty())
            .unwrap_or(false)
            || nats_url.contains('@');
        let defaults: &[&str] = if has_creds {
            &["QUEEN.>", "KANNAKA.>", "RADIO.>", "KAX.>", "EYE.>"]
        } else {
            // Anon-visible set, mirroring the server's anonymous subscribe
            // allowlist. A broad wildcard here would be denied wholesale.
            &[
                "QUEEN.>",
                "KANNAKA.activity.>",
                "KANNAKA.events.>",
                "KANNAKA.consciousness",
                "KANNAKA.dreams",
                "KANNAKA.exemplar.>",
                "KANNAKA.presence.>",
            ]
        };
        for s in defaults {
            subjects.push(s.to_string());
        }
    }

    eprintln!(
        "[tail] connecting to {nats_url} — subjects: {subjects:?}"
    );

    // One dedicated transport per subject — the transport documents a
    // one-subscription-per-connection model, so the cleanest way to
    // multiplex is one TCP socket per wildcard. Five sockets is cheap.
    let stdout_mu = std::sync::Arc::new(std::sync::Mutex::new(()));
    let mut handles = Vec::new();
    for subj in subjects {
        let url = nats_url.clone();
        let mu = std::sync::Arc::clone(&stdout_mu);
        handles.push(std::thread::spawn(move || loop {
            let transport = match kannaka_memory::nats::SwarmTransport::connect(&url) {
                Ok(t) => t,
                Err(e) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[tail] {subj} connect failed: {e} (retry 5s)"
                    );
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
            };
            let mut sub = match transport.subscribe(&subj) {
                Ok(s) => s,
                // #1101: an ACL refusal is the broker's final answer for this
                // identity. Retrying it every five seconds with a fresh
                // connection was the 2026-10-07 hub storm (one connection every
                // ~5 s, ~590 refused lines per ten minutes, for hours). Drop the
                // subject; the other subjects' threads keep tailing.
                Err(e) if e.is_subscribe_refusal() => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[tail] {subj} refused by the broker for this identity; dropping this subject for the rest of the process (kannaka-memory#1101): {e}"
                    );
                    break;
                }
                Err(e) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "[tail] {subj} subscribe failed: {e} (retry 5s)"
                    );
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
            };
            // Block indefinitely; Ctrl+C terminates the process.
            let _ = sub.set_timeout(None);
            eprintln!("[tail] {subj} subscribed");
            loop {
                match sub.next_event() {
                    SubEvent::Msg(msg) => {
                        let payload_str = std::str::from_utf8(&msg.payload).unwrap_or("<binary>");
                        // SECURITY (increment-0): subject + payload are wire
                        // data on the open swarm. A valid-JSON payload is
                        // re-escaped by serde on output (so control bytes can't
                        // reach the terminal raw), but the subject and the
                        // non-JSON fallback are embedded as bare strings —
                        // sanitize those to strip ANSI/control sequences.
                        let payload_json: serde_json::Value = serde_json::from_str(payload_str)
                            .unwrap_or_else(|_| {
                                serde_json::Value::String(kannaka_memory::sanitize_display(
                                    payload_str,
                                ))
                            });
                        let line = serde_json::json!({
                            "ts": chrono::Utc::now().timestamp_millis(),
                            "subject": kannaka_memory::sanitize_display(&msg.subject),
                            "payload": payload_json,
                        });
                        let _guard = mu.lock();
                        println!("{line}");
                        let _ = std::io::stdout().flush();
                    }
                    // No timeout is set; defensive — keep polling.
                    SubEvent::Timeout => continue,
                    // Connection closed — break to the reconnect path.
                    SubEvent::Closed => break,
                }
            }
            let _ = writeln!(
                std::io::stderr(),
                "[tail] {subj} disconnected — reconnecting in 2s"
            );
            std::thread::sleep(std::time::Duration::from_secs(2));
        }));
    }

    // Block forever — Ctrl+C kills the process. Joining the threads would
    // hang the same way, so just sleep the main thread.
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[cfg(not(feature = "nats"))]
pub(crate) fn handle_swarm_tail(_: &KannakaConfig, _: &[String]) {
    eprintln!("swarm tail requires the 'nats' feature");
    std::process::exit(1);
}

// ── #563: swarm-serve hardness helpers ──────────────────────

/// Pure freshness decision (unit-testable without a filesystem). Given the
/// mtime the HRM had when this daemon loaded it, the mtime observed now, and
/// the pending observation (a changed mtime we're waiting to settle), decide
/// the next pending state and whether to restart-to-reload.
///
/// A change only triggers a reload after it has been observed unchanged for
/// `settle` — so a writer mid-flush (or a multi-step dream write) never gets
/// loaded half-finished. A change that keeps changing keeps re-arming.
#[cfg(feature = "nats")]
fn freshness_decision(
    loaded: std::time::SystemTime,
    current: std::time::SystemTime,
    pending: Option<(std::time::SystemTime, std::time::Instant)>,
    now: std::time::Instant,
    settle: std::time::Duration,
) -> (Option<(std::time::SystemTime, std::time::Instant)>, bool) {
    if current == loaded {
        // Back to the loaded state (or never changed) — disarm.
        return (None, false);
    }
    match pending {
        Some((seen, since)) if seen == current => {
            if now.duration_since(since) >= settle {
                (pending, true) // changed AND stable long enough — reload
            } else {
                (pending, false) // changed, still settling
            }
        }
        // First sighting of this mtime (or it moved again mid-settle): re-arm.
        _ => (Some((current, now)), false),
    }
}

/// Replace the system `swarm serve` answers from with one loaded in the
/// background. Called between two requests.
///
/// Recalls answered from the old store while the new one was loading bumped
/// recall counts the new one has not seen (it read the sidecar before they
/// happened). So the old store writes its counts to the sidecar first, and the
/// new one reads the sidecar again: it starts with the counts a load at this
/// instant would have read. Everything else the old system held only in
/// memory is dropped with it, as it was when the reload ran on this thread.
///
/// The new store is made read-only before it serves anything, like the one
/// it replaces (single-writer policy; the loader already did this, and doing
/// it here keeps the rule next to the swap).
#[cfg(feature = "nats")]
fn swap_in_reloaded(
    sys: &mut kannaka_memory::openclaw::KannakaMemorySystem,
    fresh: Box<kannaka_memory::openclaw::KannakaMemorySystem>,
) {
    sys.flush_reactivation();
    let mut fresh = *fresh;
    if let Some(hrm) = fresh
        .engine
        .store
        .as_any_mut()
        .downcast_mut::<kannaka_memory::hrm_store::HrmStore>()
    {
        hrm.set_readonly(true);
        hrm.refresh_reactivation();
    }
    *sys = fresh;
}

/// Minimal sd_notify(3) — one datagram to $NOTIFY_SOCKET. Zero dependencies
/// (musl-static friendly); silently a no-op when the socket is unset (dev
/// shells) or on non-unix targets.
#[cfg(all(feature = "nats", unix))]
fn sd_notify(state: &str) {
    if let Ok(path) = std::env::var("NOTIFY_SOCKET") {
        if path.is_empty() {
            return;
        }
        // Abstract-namespace sockets ('@...') are not used by systemd for
        // NOTIFY_SOCKET on our targets; treat path as filesystem.
        if let Ok(sock) = std::os::unix::net::UnixDatagram::unbound() {
            let _ = sock.send_to(state.as_bytes(), &path);
        }
    }
}

#[cfg(all(feature = "nats", not(unix)))]
fn sd_notify(_state: &str) {}

/// How long one served ask may keep the watchdog fed. A full-recall ask on
/// the 1-vCPU hub runs 60-150 s of scan plus the model call — longer than the
/// unit's 90 s `WatchdogSec`, and the serve loop only pings BETWEEN messages,
/// so every such ask got the daemon killed mid-answer and the caller saw only
/// a timeout. Past this grace the keeper goes quiet and
/// the watchdog fires as before, so a wedged handler is still caught.
#[cfg(feature = "nats")]
const ASK_WATCHDOG_GRACE_DEFAULT_SECS: u64 = 600;

#[cfg(feature = "nats")]
fn ask_watchdog_grace() -> std::time::Duration {
    let secs = std::env::var("KANNAKA_SERVE_ASK_WATCHDOG_GRACE_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(ASK_WATCHDOG_GRACE_DEFAULT_SECS);
    std::time::Duration::from_secs(secs)
}

/// Feeds the systemd watchdog from a side thread while one served message is
/// handled, for at most `grace`. Dropping it stops the thread at once: the
/// thread waits on a channel whose sender the keeper holds, so the drop wakes
/// it instead of a sleep running out. A zero grace means no keeper at all.
#[cfg(feature = "nats")]
struct AskWatchdogKeeper {
    stop: Option<std::sync::mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "nats")]
impl AskWatchdogKeeper {
    fn start(grace: std::time::Duration) -> Self {
        Self::start_with(std::time::Duration::from_secs(10), grace, sd_notify)
    }

    fn start_with(
        interval: std::time::Duration,
        grace: std::time::Duration,
        notify: fn(&str),
    ) -> Self {
        use std::sync::mpsc::RecvTimeoutError;
        if grace.is_zero() {
            return Self { stop: None, handle: None };
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name("serve-watchdog".into())
            .spawn(move || {
                let started = std::time::Instant::now();
                loop {
                    let left = grace.saturating_sub(started.elapsed());
                    if left.is_zero() {
                        eprintln!(
                            "[swarm serve] one message has run past {}s — no longer feeding the watchdog",
                            grace.as_secs()
                        );
                        return;
                    }
                    match rx.recv_timeout(interval.min(left)) {
                        Err(RecvTimeoutError::Timeout) => {
                            if started.elapsed() < grace {
                                notify("WATCHDOG=1");
                            }
                        }
                        // The keeper was dropped: the message is done.
                        _ => return,
                    }
                }
            })
            .ok();
        Self { stop: Some(tx), handle }
    }
}

#[cfg(feature = "nats")]
impl Drop for AskWatchdogKeeper {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(all(test, feature = "nats"))]
mod ask_watchdog_tests {
    use super::AskWatchdogKeeper;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    static PINGS_WHILE_HELD: AtomicUsize = AtomicUsize::new(0);
    static PINGS_PAST_GRACE: AtomicUsize = AtomicUsize::new(0);

    fn count_held(state: &str) {
        assert_eq!(state, "WATCHDOG=1");
        PINGS_WHILE_HELD.fetch_add(1, Ordering::SeqCst);
    }

    fn count_grace(_state: &str) {
        PINGS_PAST_GRACE.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn feeds_while_held_and_stops_on_drop() {
        let keeper = AskWatchdogKeeper::start_with(
            Duration::from_millis(20),
            Duration::from_secs(60),
            count_held,
        );
        std::thread::sleep(Duration::from_millis(300));
        drop(keeper);
        let at_drop = PINGS_WHILE_HELD.load(Ordering::SeqCst);
        assert!(at_drop >= 3, "expected several pings while held, got {at_drop}");
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(PINGS_WHILE_HELD.load(Ordering::SeqCst), at_drop, "pinged after drop");
    }

    #[test]
    fn zero_grace_spawns_nothing() {
        let keeper =
            AskWatchdogKeeper::start_with(Duration::from_millis(20), Duration::ZERO, count_never);
        assert!(keeper.handle.is_none());
    }

    fn count_never(_state: &str) {
        panic!("a zero-grace keeper must never ping");
    }

    #[test]
    fn goes_quiet_past_grace_so_a_wedge_is_still_caught() {
        let _keeper = AskWatchdogKeeper::start_with(
            Duration::from_millis(20),
            Duration::from_millis(150),
            count_grace,
        );
        std::thread::sleep(Duration::from_millis(400));
        let at_grace = PINGS_PAST_GRACE.load(Ordering::SeqCst);
        assert!(at_grace >= 2, "expected pings inside the grace, got {at_grace}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(PINGS_PAST_GRACE.load(Ordering::SeqCst), at_grace, "pinged past grace");
    }
}

#[cfg(all(test, feature = "nats"))]
mod serve_hardness_tests {
    use super::{freshness_decision, swap_in_reloaded};
    use kannaka_memory::hrm_store::HrmStore;
    use kannaka_memory::openclaw::KannakaMemorySystem;
    use kannaka_memory::{Codebook, EncodingPipeline, SimpleHashEncoder};
    use std::time::{Duration, Instant, SystemTime};

    fn pipeline() -> EncodingPipeline {
        EncodingPipeline::new(
            Box::new(SimpleHashEncoder::new(384, 42)),
            Codebook::new(384, kannaka_memory::WAVEFRONT_DIM, 42),
        )
    }

    /// A system over the store in `dir`, as a process opening it would build
    /// one. Never publishes.
    fn open(dir: &std::path::Path) -> KannakaMemorySystem {
        let hrm = dir.join("kannaka.hrm");
        let store = if hrm.exists() {
            HrmStore::load(pipeline(), hrm).unwrap()
        } else {
            HrmStore::new(pipeline(), hrm)
        };
        let mut sys =
            KannakaMemorySystem::init_with_store_and_pipeline(dir.to_path_buf(), Box::new(store), pipeline())
                .unwrap();
        sys.set_swarm_publish(false);
        sys
    }

    fn read_only(mut sys: KannakaMemorySystem) -> KannakaMemorySystem {
        sys.engine
            .store
            .as_any_mut()
            .downcast_mut::<HrmStore>()
            .expect("an HrmStore")
            .set_readonly(true);
        sys
    }

    /// The swap `swarm serve` makes when a background load finishes: the new
    /// system replaces the old one, it is read-only, and a recall that was
    /// counted on the old store while the new one was loading is not lost.
    #[test]
    fn the_swap_keeps_recall_counts_from_the_load_window_and_stays_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let hrm = dir.path().join("kannaka.hrm");
        let (first, second);
        {
            let mut writer = open(dir.path());
            first = writer.remember("the harbor light is green").unwrap();
            second = writer.remember("trail seven floods in april").unwrap();
        }
        assert!(hrm.exists(), "the writer saved nothing");

        // The store being served, and the one a background load produced
        // (the loader makes it read-only before handing it over).
        let mut serving = read_only(open(dir.path()));
        let fresh = read_only(open(dir.path()));
        let count = |sys: &KannakaMemorySystem, id: &uuid::Uuid| {
            sys.engine.store.get(id).unwrap().expect("the memory is in the store").retrieval_count
        };
        assert_eq!((count(&fresh, &first), count(&fresh, &second)), (0, 0));

        // While that load ran, the old store answered recalls that hit `first`.
        serving.engine.store.get_mut(&first).unwrap().unwrap().retrieval_count = 3;

        swap_in_reloaded(&mut serving, Box::new(fresh));

        assert_eq!(count(&serving, &first), 3, "a recall counted during the load was lost in the swap");
        assert_eq!(count(&serving, &second), 0);

        // Read-only: nothing the swapped-in system does reaches the `.hrm`.
        let before = std::fs::read(&hrm).unwrap();
        let _ = serving.remember("this must never reach the file");
        drop(serving);
        assert_eq!(std::fs::read(&hrm).unwrap(), before, "the swapped-in store wrote the .hrm");
    }

    #[test]
    fn freshness_transitions() {
        let settle = Duration::from_secs(20);
        let t0 = SystemTime::UNIX_EPOCH;
        let t1 = t0 + Duration::from_secs(100); // first rewrite
        let t2 = t0 + Duration::from_secs(200); // second rewrite mid-settle
        let now = Instant::now();

        // Unchanged → disarmed, no reload.
        assert_eq!(freshness_decision(t0, t0, None, now, settle), (None, false));

        // First sighting of a change → arm, no reload yet.
        let (p, reload) = freshness_decision(t0, t1, None, now, settle);
        assert_eq!(p.map(|(m, _)| m), Some(t1));
        assert!(!reload);

        // Same change, settle not elapsed → hold.
        let (p2, reload) = freshness_decision(t0, t1, p, now + Duration::from_secs(5), settle);
        assert_eq!(p2.map(|(m, _)| m), Some(t1));
        assert!(!reload);

        // Same change, settle elapsed → reload.
        let (_, reload) = freshness_decision(t0, t1, p, now + Duration::from_secs(25), settle);
        assert!(reload);

        // Change moved again mid-settle → re-arm on the new mtime, no reload.
        let (p3, reload) = freshness_decision(t0, t2, p, now + Duration::from_secs(25), settle);
        assert_eq!(p3.map(|(m, _)| m), Some(t2));
        assert!(!reload);

        // File restored to the loaded mtime (e.g. snapshot rollback) → disarm.
        assert_eq!(
            freshness_decision(t0, t0, p, now + Duration::from_secs(25), settle),
            (None, false)
        );
    }
}

#[cfg(all(test, feature = "nats"))]
mod neighbors_tests {
    use super::neighbors_top_k;

    /// Absent `top_k` uses the documented default rather than 0 (which would
    /// return nothing and look like an empty memory).
    #[test]
    fn absent_top_k_defaults_to_ten() {
        assert_eq!(neighbors_top_k(&serde_json::json!({ "query": "x" })), 10);
    }

    /// The value comes straight off the NATS wire and drives allocation, a
    /// per-result `store.get` and JSON serialization, so an unbounded one is an
    /// OOM lever on the 1-vCPU hub. Same cap recall and `cores` already apply.
    #[test]
    fn hostile_top_k_is_clamped() {
        assert_eq!(
            neighbors_top_k(&serde_json::json!({ "top_k": 4_000_000_000u64 })),
            100
        );
    }

    /// Zero would make a well-formed request return nothing at all; floor it so
    /// a caller always gets the answer it asked a question to get.
    #[test]
    fn zero_top_k_floors_to_one() {
        assert_eq!(neighbors_top_k(&serde_json::json!({ "top_k": 0 })), 1);
    }

    /// A sane value passes through untouched.
    #[test]
    fn in_range_top_k_passes_through() {
        assert_eq!(neighbors_top_k(&serde_json::json!({ "top_k": 25 })), 25);
    }

    /// A non-numeric `top_k` falls back to the default instead of failing the
    /// whole request — the query is still answerable.
    #[test]
    fn non_numeric_top_k_falls_back_to_default() {
        assert_eq!(neighbors_top_k(&serde_json::json!({ "top_k": "lots" })), 10);
    }
}

/// #890: a node must not re-absorb exemplars it published under an override.
///
/// `swarm exemplars publish --agent-id X` publishes under X, but both absorb
/// sweeps compared the incoming source against `cfg.agent.id` alone. The node's
/// own material then came back as a peer's: false cross-agent novelty,
/// provenance stamped `swarm:<override>`, and autoabsorb quota spent on its own
/// output.
#[cfg(all(test, feature = "nats"))]
mod self_identity_tests {
    use super::*;

    fn cfg_with_dir(id: &str, dir: &std::path::Path) -> KannakaConfig {
        let mut cfg = KannakaConfig::default();
        cfg.agent.id = id.to_string();
        // store_dir() derives the directory from hrm.path's parent (#769).
        cfg.hrm.path = dir.join("kannaka.hrm").to_string_lossy().to_string();
        cfg
    }

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "km-self-ids-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_configured_identity_is_always_self() {
        let d = tmpdir("cfg");
        let cfg = cfg_with_dir("flaukowski", &d);
        assert!(self_identities(&cfg).contains("flaukowski"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_override_published_under_is_recognised_as_self_afterwards() {
        let d = tmpdir("override");
        let cfg = cfg_with_dir("flaukowski", &d);

        // The control: before publishing, that id is a stranger and absorb
        // SHOULD take its material. Without this the assertion below could
        // pass on a set that contains everything.
        assert!(
            !self_identities(&cfg).contains("cron-self-repro-agent"),
            "control failed: an id never published under must not count as self"
        );

        record_published_identity(&cfg, "cron-self-repro-agent");

        let ids = self_identities(&cfg);
        assert!(
            ids.contains("cron-self-repro-agent"),
            "an exemplar published under an override must be recognised as our own"
        );
        assert!(
            ids.contains("flaukowski"),
            "recording an override must not displace the configured identity"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recording_the_configured_identity_writes_nothing() {
        // It is already self by definition; writing it would grow the file
        // without bound across runs.
        let d = tmpdir("noop");
        let cfg = cfg_with_dir("flaukowski", &d);
        record_published_identity(&cfg, "flaukowski");
        record_published_identity(&cfg, "");
        assert!(
            !published_identities_path(&cfg).exists(),
            "no override was used, so there was nothing to record"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_record_survives_a_second_process() {
        // The whole point: publish happens in one invocation, absorb in a
        // later one. An in-memory set would pass every other test here.
        let d = tmpdir("persist");
        let cfg = cfg_with_dir("flaukowski", &d);
        record_published_identity(&cfg, "cron-self-repro-agent");

        let reloaded = cfg_with_dir("flaukowski", &d);
        assert!(
            self_identities(&reloaded).contains("cron-self-repro-agent"),
            "the override must be readable by a later invocation, not just this one"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(all(test, feature = "nats"))]
mod recall_event_tests {
    use super::{recalled_ids, sha256_hex};

    #[test]
    fn recalled_ids_keeps_rank_order_and_skips_unparseable_rows() {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let rows = vec![
            serde_json::json!({"id": a.to_string(), "similarity": 0.9, "content": "x"}),
            serde_json::json!({"id": "not-a-uuid", "similarity": 0.8}),
            serde_json::json!({"id": b.to_string(), "similarity": 0.7}),
        ];
        let (ids, sims) = recalled_ids(&rows);
        assert_eq!(ids, vec![a, b]);
        assert_eq!(sims, vec![0.9, 0.7]);
    }

    /// A private or retracted row has no text and no similarity. It is still
    /// named in the event, at the strength it went out with.
    #[test]
    fn recalled_ids_names_a_withheld_row_at_its_strength() {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let rows = vec![
            serde_json::json!({"id": a.to_string(), "strength": 0.5, "content_withheld": "private"}),
            serde_json::json!({"id": b.to_string()}),
        ];
        assert_eq!(recalled_ids(&rows), (vec![a, b], vec![0.5, 0.0]));
    }

    #[test]
    fn query_hash_is_sha256_hex() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

/// A private message never leaves in a recall or neighbours reply as text.
#[cfg(all(test, feature = "nats"))]
mod private_rows_on_the_bus_tests {
    use super::{_neighbors_reply, _recall_rows};
    use kannaka_memory::hrm_store::HrmStore;
    use kannaka_memory::openclaw::KannakaMemorySystem;
    use kannaka_memory::{Codebook, EncodingPipeline, SimpleHashEncoder};

    const PRIVATE: &str = "[Provenance: said in a private message under my name on nostr at \
                           2026-12-10T10:00:00Z] the quillwort ferry leaves the zebrafinch pier at nine";
    const OPEN: &str = "the quillwort ferry timetable is pinned at the harbour office door";

    fn pipeline() -> EncodingPipeline {
        EncodingPipeline::new(
            Box::new(SimpleHashEncoder::new(384, 42)),
            Codebook::new(384, kannaka_memory::WAVEFRONT_DIM, 42),
        )
    }

    /// A throwaway store holding one private message and one ordinary memory
    /// about the same thing. Never publishes.
    fn sys_with_both() -> (tempfile::TempDir, KannakaMemorySystem, uuid::Uuid, uuid::Uuid) {
        let dir = tempfile::tempdir().unwrap();
        let store = HrmStore::new(pipeline(), dir.path().join("kannaka.hrm"));
        let mut sys = KannakaMemorySystem::init_with_store_and_pipeline(
            dir.path().to_path_buf(),
            Box::new(store),
            pipeline(),
        )
        .unwrap();
        sys.set_swarm_publish(false);
        let private = sys.remember(PRIVATE).unwrap();
        let open = sys.remember(OPEN).unwrap();
        (dir, sys, private, open)
    }

    fn row<'a>(rows: &'a [serde_json::Value], id: &uuid::Uuid) -> &'a serde_json::Value {
        let id = id.to_string();
        rows.iter()
            .find(|r| r["id"] == id.as_str())
            .unwrap_or_else(|| panic!("no row for {id} in {rows:?}"))
    }

    /// The texts of a recall or neighbours reply, sorted.
    fn texts(rows: &[serde_json::Value]) -> Vec<String> {
        let mut t: Vec<String> =
            rows.iter().map(|r| r["content"].as_str().expect("a row with no text").to_string()).collect();
        t.sort_unstable();
        t
    }

    fn neighbour_texts(sys: &mut KannakaMemorySystem, query: &str) -> Vec<String> {
        let req = serde_json::json!({ "query": query, "top_k": 8 });
        let reply = _neighbors_reply(sys, "agent-a", req.to_string().as_bytes());
        texts(reply["neighbors"].as_array().expect("neighbors"))
    }

    const PLAIN: [&str; 4] = [
        "bread is baked before sunrise",
        "the library closes early on friday",
        "a red kite circled the hill",
        "rain filled the old stone basin",
    ];

    /// A word that is only in a private message gets the answer a word found
    /// nowhere gets, so trying words one by one shows nothing.
    #[test]
    fn a_word_only_in_a_private_message_answers_like_a_word_found_nowhere() {
        let answers = |word: &str| {
            let (_dir, mut sys, _, _) = sys_with_both();
            for p in PLAIN {
                sys.remember(p).unwrap();
            }
            let mut all = vec![texts(&_recall_rows(&mut sys, word, 8)), neighbour_texts(&mut sys, word)];
            #[cfg(feature = "nostr")]
            {
                let mut link = over_the_link(&mut sys, word, 8);
                link.sort_unstable();
                all.push(link);
            }
            all
        };
        let nowhere = answers("xylophone");
        for a in &nowhere {
            assert_eq!(a.len(), PLAIN.len() + 1, "{a:?}");
        }
        for word in ["zebrafinch", "nostr"] {
            assert_eq!(answers(word), nowhere, "{word}");
        }
    }

    /// Answering someone else strengthens what was sent and nothing more.
    #[test]
    fn memories_that_are_not_sent_keep_their_strength() {
        let (_dir, mut sys, _, _) = sys_with_both();
        for i in 0..12 {
            sys.remember(&format!("{PRIVATE} and again on day {i}")).unwrap();
            sys.remember(&format!("a quillwort ferry poster hangs in window {i}")).unwrap();
        }
        for query in ["quillwort ferry", "xylophone"] {
            let state = |sys: &KannakaMemorySystem| -> std::collections::HashMap<uuid::Uuid, (u32, u64)> {
                sys.all_memories()
                    .unwrap()
                    .iter()
                    .map(|m| (m.id, (m.amplitude.to_bits(), m.retrieval_count as u64)))
                    .collect()
            };
            let before = state(&sys);
            let sent: Vec<String> = _recall_rows(&mut sys, query, 3)
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(sent.len(), 3);
            for (id, was) in state(&sys) {
                if !sent.contains(&id.to_string()) {
                    assert_eq!(was, before[&id], "{query}: {id} was not sent and changed");
                }
            }
        }
    }

    /// A dream row quotes its parents, and the store does not keep which they
    /// were, so none is sent.
    #[test]
    fn a_row_a_dream_made_is_not_sent() {
        let (_dir, mut sys, _, open) = sys_with_both();
        let dream = format!("[hallucination] Synthesis of: {OPEN} | bread");
        let id = sys.hallucinate(&dream, &[open]).unwrap();
        for query in ["quillwort ferry", "xylophone"] {
            assert_eq!(texts(&_recall_rows(&mut sys, query, 8)), [OPEN]);
            assert_eq!(neighbour_texts(&mut sys, query), [OPEN]);
            #[cfg(feature = "nostr")]
            assert_eq!(over_the_link(&mut sys, query, 8), [OPEN]);
        }
        let req = serde_json::json!({ "id": id.to_string() });
        let reply = _neighbors_reply(&mut sys, "agent-a", req.to_string().as_bytes());
        assert!(reply["error"].as_str().unwrap().contains("not found"), "{reply}");
    }

    fn assert_no_private_words(wire: &str) {
        for w in ["zebrafinch", "pier at nine", "private message", "nostr"] {
            assert!(!wire.contains(w), "`{w}` reached the wire: {wire}");
        }
    }

    #[test]
    fn recall_leaves_a_private_message_out_and_sends_the_other_with_its_text() {
        let (_dir, mut sys, _, open) = sys_with_both();
        let rows = _recall_rows(&mut sys, "quillwort ferry", 10);

        assert_eq!(rows.len(), 1, "{rows:?}");
        let o = row(&rows, &open);
        assert_eq!(o["content"], OPEN);
        assert!(o.get("similarity").is_some() && o.get("phase").is_some());
        assert_no_private_words(&serde_json::Value::Array(rows).to_string());
    }

    #[test]
    fn neighbours_leave_a_private_message_out_and_send_the_other_with_its_text() {
        let (_dir, mut sys, _, open) = sys_with_both();
        let req = serde_json::json!({ "query": "quillwort ferry", "top_k": 10 });
        let reply = _neighbors_reply(&mut sys, "agent-a", req.to_string().as_bytes());
        let rows = reply["neighbors"].as_array().expect("neighbors").clone();

        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(row(&rows, &open)["content"], OPEN);
        assert_no_private_words(&reply.to_string());
    }

    #[test]
    fn a_private_message_is_not_an_anchor_for_neighbours_and_an_ordinary_memory_is() {
        let (_dir, mut sys, private, open) = sys_with_both();

        let req = serde_json::json!({ "id": private.to_string() });
        let reply = _neighbors_reply(&mut sys, "agent-a", req.to_string().as_bytes());
        assert!(reply.get("neighbors").is_none(), "{reply}");
        assert_no_private_words(&reply.to_string());

        // The refusal is the answer a missing id gets, with only the id
        // differing: nothing in it says the memory exists.
        let missing = uuid::Uuid::new_v4();
        let req = serde_json::json!({ "id": missing.to_string() });
        let absent = _neighbors_reply(&mut sys, "agent-a", req.to_string().as_bytes());
        assert_eq!(
            reply.to_string().replace(&private.to_string(), "ID"),
            absent.to_string().replace(&missing.to_string(), "ID"),
        );
        assert!(absent["error"].as_str().unwrap().contains("not found"), "{absent}");

        let req = serde_json::json!({ "id": open.to_string() });
        let reply = _neighbors_reply(&mut sys, "agent-a", req.to_string().as_bytes());
        assert!(reply["neighbors"].is_array(), "{reply}");
        assert_no_private_words(&reply.to_string());
    }

    // ---- the sealed link ----

    /// Seal the hits as the link responder does and open them as the caller
    /// does: what these tests check is what the caller can read.
    #[cfg(feature = "nostr")]
    fn over_the_link(sys: &mut KannakaMemorySystem, query: &str, top_k: u8) -> Vec<String> {
        use kannaka_memory::link::{open_reply, open_request, seal_reply, seal_request, Keys, STATUS_OK};
        let (keys, now, nonce) = (Keys::derive(&[7u8; 32]), 1_800_000_000, [1u8; 12]);
        let frame = seal_request(&keys, now, &nonce, top_k, query).unwrap();
        let req = open_request(&keys, &frame, now).unwrap();
        let hits = super::_link_hits(sys, &req.query, req.top_k as usize).unwrap();
        let reply = seal_reply(&keys, &req, now, &[2u8; 12], STATUS_OK, &hits);
        let opened = open_reply(&keys, &reply, &nonce).unwrap();
        opened.hits.into_iter().map(|h| h.text).collect()
    }

    #[cfg(feature = "nostr")]
    #[test]
    fn the_link_leaves_a_private_message_out_and_sends_the_other() {
        let (_dir, mut sys, _, _) = sys_with_both();
        // A query with words in common takes the beam, one without takes the
        // full recall.
        assert_eq!(over_the_link(&mut sys, "quillwort ferry", 8), [OPEN]);
        assert_eq!(over_the_link(&mut sys, "xylophone", 8), [OPEN]);
        // She herself still recalls it, words and all.
        assert!(sys.recall("quillwort ferry", 8).unwrap().iter().any(|r| r.content == PRIVATE));
    }

    #[cfg(feature = "nostr")]
    #[test]
    fn private_messages_do_not_use_up_the_places_of_other_hits_on_the_link() {
        let (_dir, mut sys, _, _) = sys_with_both();
        // Private messages that answer the query better than anything else.
        for i in 0..20 {
            sys.remember(&format!(
                "[Provenance: said in a private message under my name on nostr at \
                 2026-12-10T11:{i:02}:00Z] quillwort ferry"
            ))
            .unwrap();
        }
        for place in ["bakery", "library", "chapel"] {
            sys.remember(&format!("a quillwort ferry poster hangs in the {place} window")).unwrap();
        }
        let query = "what was said in a private message on nostr about the quillwort ferry";
        // The premise: the first three places all go to private messages.
        let beam = kannaka_memory::agent::attention_beam_for_prompt(&sys, query, 64);
        let plain = sys.recall_with_beam(&beam, query, 3).unwrap();
        assert!(plain.iter().all(|r| r.content.contains("private message")), "{plain:?}");

        let texts = over_the_link(&mut sys, query, 3);
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert_no_private_words(&texts.join("\n"));
    }

    #[cfg(feature = "nostr")]
    #[test]
    fn the_link_leaves_a_retracted_memory_out_and_sends_the_one_that_corrects_it() {
        use kannaka_memory::retraction::{content_hash, sidecar_path, Kind, Record, GENESIS};
        let (dir, mut sys, _, open) = sys_with_both();
        let right = "the harbour office moved the timetable to the chapel";
        let right_id = sys.remember(right).unwrap();
        sys.save().unwrap();
        assert!(over_the_link(&mut sys, "quillwort ferry", 8).iter().any(|t| t == OPEN));

        // One record, as `kannaka retract` writes it. Not through `append`:
        // only that command may hold the authority it asks for.
        let record = Record {
            kind: Kind::Retract,
            id: open,
            content_hash: content_hash(OPEN),
            corrected_by: Some(right_id),
            by: "test".into(),
            at: "2026-12-04T12:00:00Z".into(),
            why: "a test".into(),
            prev: GENESIS.into(),
        };
        let line = serde_json::to_string(&record).unwrap() + "\n";
        std::fs::write(sidecar_path(&dir.path().join("kannaka.hrm")), line).unwrap();

        // The other memory takes its place, and no reply says one was held back.
        for top_k in [1, 8] {
            assert_eq!(over_the_link(&mut sys, "quillwort ferry", top_k), [right]);
        }
        assert_eq!(texts(&_recall_rows(&mut sys, "quillwort ferry", 8)), [right]);
        assert_eq!(neighbour_texts(&mut sys, "quillwort ferry"), [right]);
    }
}

/// The refusal as it leaves the serve handler, read off a loopback socket that
/// stands in for the bus. No ask here gets past the limiter: every bucket is
/// spent before the handler is called, so nothing is recalled and no model is
/// reached.
#[cfg(all(test, feature = "nats"))]
mod refusal_on_the_wire_tests {
    use kannaka_memory::hrm_store::HrmStore;
    use kannaka_memory::nats::{NatsMessage, SwarmTransport};
    use kannaka_memory::openclaw::KannakaMemorySystem;
    use kannaka_memory::serve_guard::{requester_key, ServeRateLimiter, WINDOW_SECS};
    use kannaka_memory::{Codebook, EncodingPipeline, SimpleHashEncoder};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::{Arc, Mutex};

    fn pipeline() -> EncodingPipeline {
        EncodingPipeline::new(
            Box::new(SimpleHashEncoder::new(384, 42)),
            Codebook::new(384, kannaka_memory::WAVEFRONT_DIM, 42),
        )
    }

    type Published = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

    /// A broker that answers the handshake and keeps every PUB it is sent.
    fn broker() -> (String, Published) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let published: Published = Arc::new(Mutex::new(Vec::new()));
        let seen = published.clone();
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                let Ok(mut sock) = sock else { return };
                let seen = seen.clone();
                std::thread::spawn(move || {
                    let _ = sock.write_all(b"INFO {\"server_id\":\"fake\",\"proto\":1,\"max_payload\":1048576}\r\n");
                    let _ = sock.flush();
                    let mut reader = BufReader::new(sock.try_clone().expect("clone"));
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if line.starts_with("PING") {
                            let _ = sock.write_all(b"PONG\r\n");
                            let _ = sock.flush();
                        } else if line.starts_with("PUB ") {
                            let parts: Vec<&str> = line.split_whitespace().collect();
                            let len: usize = parts.last().and_then(|n| n.parse().ok()).unwrap_or(0);
                            let mut body = vec![0u8; len + 2];
                            if reader.read_exact(&mut body).is_err() {
                                return;
                            }
                            body.truncate(len);
                            seen.lock().unwrap().push((parts[1].to_string(), body));
                        }
                    }
                });
            }
        });
        (format!("nats://{addr}"), published)
    }

    fn ask(from: &str, reply_to: &str) -> NatsMessage {
        NatsMessage {
            subject: "KANNAKA.ask.test-node".to_string(),
            payload: serde_json::json!({ "from": from, "text": "are you there?" }).to_string().into_bytes(),
            reply_to: Some(reply_to.to_string()),
        }
    }

    #[test]
    fn a_refused_ask_gets_the_readable_reply_and_the_number_of_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = HrmStore::new(pipeline(), dir.path().join("kannaka.hrm"));
        let mut sys =
            KannakaMemorySystem::init_with_store_and_pipeline(dir.path().to_path_buf(), Box::new(store), pipeline())
                .unwrap();
        sys.set_swarm_publish(false);
        let cfg = super::KannakaConfig::default();
        let (url, published) = broker();
        let transport = SwarmTransport::connect_request_only(&url).expect("handshake");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();

        // Spend every bucket first, the way earlier asks would have.
        let mut by_name = ServeRateLimiter::new(1, 1000).with_per_name("city-private=2");
        let (city, near, other) = ("_INBOX.req.11.a.1", "_INBOX.req.22.b.1", "_INBOX.req.33.c.1");
        for _ in 0..2 {
            assert!(by_name.check(&requester_key(Some("city-private"), Some(city)), Some("city-private"), now).is_allow());
        }
        assert!(by_name.check(&requester_key(Some("city-private2"), Some(near)), Some("city-private2"), now).is_allow());
        let mut by_total = ServeRateLimiter::new(60, 1).with_per_name("city-private=300");
        by_total.commit_global(now);

        let mut serve = |from: &str, reply_to: &str, limiter: &mut ServeRateLimiter| {
            super::_handle_serve_msg(
                &mut sys,
                &cfg,
                &transport,
                &ask(from, reply_to),
                false,
                0.4,
                "test-node",
                &url,
                limiter,
                None,
                None,
                None,
            );
        };
        serve("city-private", city, &mut by_name);
        serve("city-private2", near, &mut by_name);
        serve("city-private", other, &mut by_total);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while published.lock().unwrap().len() < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(transport);
        let replies: Vec<(String, serde_json::Value)> = published
            .lock()
            .unwrap()
            .iter()
            .map(|(subject, body)| (subject.clone(), serde_json::from_slice(body).expect("a reply is json")))
            .collect();
        assert_eq!(replies.len(), 3, "one reply per refused ask, each to its own inbox: {replies:?}");

        let expect = |n: usize, inbox: &str, sentence: &str, by: &str| {
            let (subject, reply) = &replies[n];
            assert_eq!(subject, inbox);
            assert_eq!(reply["from"], "test-node");
            assert_eq!(reply["error"], sentence);
            assert_eq!(reply["refused"], "limit");
            assert_eq!(reply["limited_by"], by);
            let secs = reply["retry_after_secs"].as_u64().expect("a number of seconds");
            assert!((1..=WINDOW_SECS).contains(&secs), "{secs}");
            assert!(secs > WINDOW_SECS - 600, "the window was opened a moment ago: {secs}");
            assert_eq!(reply.as_object().unwrap().len(), 5, "nothing else is said: {reply}");
        };
        // The listed name is refused at its own number, so the handler passed
        // `from` to the limiter: without it this bucket would be held to 1.
        expect(0, city, "rate limited: this node answers at most 2 asks per requester per hour. Try again later.", "requester");
        // A name that only contains the listed one is held to the common number.
        expect(1, near, "rate limited: this node answers at most 1 asks per requester per hour. Try again later.", "requester");
        // The total stops the listed name too.
        expect(2, other, "rate limited: this node answers at most 1 asks per hour in total. Try again later.", "total");
    }
}
