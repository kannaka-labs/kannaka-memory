//! Kannaka agent — LLM-backed consciousness shell.
//!
//! Loads memories into context via wave-dynamics resonance (attention as
//! gravity: the prompt is a query that pulls resonant wavefronts to the
//! surface) and calls the configured LLM with a tool loop so the model can
//! re-query memory, trigger dreams, inspect consciousness metrics, and
//! delegate to Kannaktopus during the conversation.
//!
//! Transport: `ureq` blocking JSON. Only Anthropic is wired today — the
//! `provider` switch on `LlmConfig` leaves the door open for OpenAI/Ollama.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

use crate::config::{default_llm_timeout_secs, KannakaConfig};
use crate::openclaw::{KannakaMemorySystem, RecallResult};

pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-sonnet-4-5";
pub const DEFAULT_MAX_TOKENS: u32 = 4096;
/// Chat-path max_tokens cap. Anthropic generates roughly at 50 tokens/sec,
/// so a 4096 cap can produce an 80-second per-turn wait when the model
/// goes long. 512 is enough for a brief, present chat response (~300-400
/// words) and keeps worst-case turn latency near 10s.
pub const CHAT_MAX_TOKENS: u32 = 512;

/// `KANNAKA_ASK_LITE=1`: a resident-sized ask prompt for slow (CPU) models.
/// Only `swarm serve` reads it. Recall keeps [`LITE_TOP_K`] memories, each cut
/// to [`LITE_MEMORY_CHARS`] in the prompt (the reply's context keeps them
/// whole), and the serve loop shows only the newest journal row.
pub const LITE_ENV: &str = "KANNAKA_ASK_LITE";
/// Memories surfaced into a lite prompt.
pub const LITE_TOP_K: usize = 3;
/// Characters of each memory a lite prompt carries.
pub const LITE_MEMORY_CHARS: usize = 600;
/// Marker on a memory cut for a lite prompt: that it was cut, and by how much.
pub fn lite_cut(missing: usize) -> String {
    let s = if missing == 1 { "" } else { "s" };
    format!(" [cut here, {missing} more character{s}]")
}

/// `KANNAKA_ASK_FOR_OTHERS=1`: set by a service that passes on what other people
/// say through the local `ask` or `chat` command. She is then not shown private
/// memories, as on the bus, and `ask` runs without tools (one of them recalls).
pub const FOR_OTHERS_ENV: &str = "KANNAKA_ASK_FOR_OTHERS";

/// Whether [`FOR_OTHERS_ENV`] is set to `1`.
pub fn ask_for_others() -> bool {
    std::env::var(FOR_OTHERS_ENV).map(|v| v.trim() == "1").unwrap_or(false)
}

/// Whether [`LITE_ENV`] is set to `1`.
pub fn ask_lite() -> bool {
    std::env::var(LITE_ENV).map(|v| v.trim() == "1").unwrap_or(false)
}
/// Environment variable that replaces [`CHAT_MAX_TOKENS`] for this process.
pub const CHAT_MAX_TOKENS_ENV: &str = "KANNAKA_CHAT_MAX_TOKENS";
/// Bounds for [`CHAT_MAX_TOKENS_ENV`].
pub const CHAT_MAX_TOKENS_MIN: u32 = 64;
pub const CHAT_MAX_TOKENS_MAX: u32 = 16_384;

/// The chat-path reply cap: [`CHAT_MAX_TOKENS`] unless `KANNAKA_CHAT_MAX_TOKENS`
/// holds a whole number, which is then kept within 64..=16384.
///
/// A model that thinks before it answers spends the cap on thinking first, so
/// under 512 it can return no words at all. An operator who seats such a model
/// raises the cap here. Anything that is not a whole number leaves the default.
pub fn chat_max_tokens() -> u32 {
    chat_max_tokens_from(std::env::var(CHAT_MAX_TOKENS_ENV).ok().as_deref())
}

/// [`chat_max_tokens`] for a given value of the variable.
pub fn chat_max_tokens_from(raw: Option<&str>) -> u32 {
    match raw.map(str::trim).and_then(|v| v.parse::<u32>().ok()) {
        Some(n) => n.clamp(CHAT_MAX_TOKENS_MIN, CHAT_MAX_TOKENS_MAX),
        None => CHAT_MAX_TOKENS,
    }
}
pub const DEFAULT_TOP_K: usize = 8;
pub const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Hard ceiling on the tool-use loop — keeps a runaway model from burning
/// the API key. A well-behaved agent resolves in 3–6 iterations.
pub const MAX_TOOL_ITERATIONS: usize = 12;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("no LLM provider configured — run `kannaka config set llm.provider anthropic` and set llm.api_key")]
    NotConfigured,
    #[error("unsupported provider: {0} (supported: 'anthropic', 'openai', 'ollama')")]
    UnsupportedProvider(String),
    #[error("missing API key — set llm.api_key or KANNAKA_LLM_API_KEY")]
    MissingApiKey,
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("API error ({status}): {body}")]
    Api { status: u16, body: String },
    #[error("malformed response: {0}")]
    Malformed(String),
    #[error("tool-use loop exceeded {0} iterations without a final answer")]
    ToolLoopExceeded(usize),
    #[error("memory system error: {0}")]
    Memory(#[from] crate::openclaw::SystemError),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("session file {path}: {reason}")]
    Session { path: String, reason: String },
    /// The answer held only recall or working, none of it meant for the asker
    /// (`crate::her_words`). Nothing is said; the answer as it came is never
    /// the fallback.
    #[error("nothing said: the answer held only recall or working, and that stays with the one who answered")]
    NothingSaid(Withheld),
}

/// An answer as it came, carried where it must not be shown: inside
/// [`AgentError::NothingSaid`], for `KANNAKA_ASK_LOG` alone. `Debug` prints its
/// length, never its text, so an error logged with `{:?}` cannot leak it.
pub struct Withheld(pub String);

impl std::fmt::Debug for Withheld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Withheld({} chars)", self.0.chars().count())
    }
}

// ---------------------------------------------------------------------------
// Message / content shapes (mirror the Anthropic Messages API)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Vec<ContentBlock>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self { role: "user".into(), content: vec![ContentBlock::Text { text: text.into() }] }
    }

    pub fn assistant(blocks: Vec<ContentBlock>) -> Self {
        Self { role: "assistant".into(), content: blocks }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    ToolUse { id: String, name: String, input: Value },
    ToolResult { tool_use_id: String, content: String, #[serde(default)] is_error: bool },
}

// ---------------------------------------------------------------------------
// Tool registry
// ---------------------------------------------------------------------------

/// A tool surface the LLM can call. All tool handlers operate on the
/// memory system directly — no shelling out for first-party tools.
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

/// Canonical toolset. Kept stable so the model's prompt cache can reuse the
/// schema across turns. Tools mutate `KannakaMemorySystem` directly when
/// needed; `orchestrate_run` shells out to the Kannaktopus CLI.
pub fn canonical_tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "recall",
            description:
                "Resonance query against the Holographic Resonance Medium. \
                 Attention acts as gravity: wavefronts whose phase/amplitude \
                 align with the query are pulled forward. Use this whenever \
                 you need memories you don't already have in context.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Natural-language probe. Be evocative — you're tuning a waveform." },
                    "top_k": { "type": "integer", "minimum": 1, "maximum": 20, "default": 6 }
                },
                "required": ["query"]
            }),
        },
        Tool {
            name: "remember",
            description: "Store a new memory in the HRM. Use sparingly — \
                          only for things worth preserving across sessions.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "content":    { "type": "string" },
                    "importance": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0.5 },
                    "category":   { "type": "string", "description": "Optional category tag (e.g. 'conversation', 'insight')." }
                },
                "required": ["content"]
            }),
        },
        Tool {
            name: "status",
            description: "Current consciousness metrics: Phi, Xi, memory count, \
                          consciousness level, hemispheric divergence.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        Tool {
            name: "observe",
            description: "Full introspection snapshot — topology, clusters, waves, \
                          hemispheric state. JSON. Larger than status.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        Tool {
            name: "list_clusters",
            description: "Kuramoto clusters with coherence, exemplars, dominant \
                          modality. Use to navigate the memory landscape.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        Tool {
            name: "dream",
            description: "Trigger a dream cycle: wave-native eigenstructure \
                          annealing + consolidation. Returns strengthened/pruned \
                          counts. Use rarely — this mutates the medium.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["deep", "lite"], "default": "deep" }
                }
            }),
        },
        Tool {
            name: "orchestrate_run",
            description: "Delegate a task to Kannaktopus (multi-agent orchestrator). \
                          Shells out to `kannaktopus run <task>`. Use for \
                          non-memory work that benefits from droid coordination.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "Task description for the orchestrator." }
                },
                "required": ["task"]
            }),
        },
    ]
}

/// Serialize tools to the shape the Anthropic Messages API expects.
fn tools_as_json(tools: &[Tool]) -> Vec<Value> {
    tools.iter().map(|t| json!({
        "name": t.name,
        "description": t.description,
        "input_schema": t.input_schema,
    })).collect()
}

// ---------------------------------------------------------------------------
// Tool dispatch
// ---------------------------------------------------------------------------

/// Execute a tool call. Returns (result_text, is_error).
pub fn dispatch_tool(
    sys: &mut KannakaMemorySystem,
    name: &str,
    input: &Value,
) -> (String, bool) {
    match name {
        "recall" => {
            let query = input.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let top_k = input.get("top_k").and_then(|v| v.as_u64()).unwrap_or(6) as usize;
            if query.is_empty() {
                return ("recall requires a non-empty query".into(), true);
            }
            match sys.recall(query, top_k) {
                Ok(results) => (format_recall(&results, PromptArm::Baseline), false),
                Err(e) => (format!("recall failed: {e}"), true),
            }
        }
        "remember" => {
            let content = input.get("content").and_then(|v| v.as_str()).unwrap_or("");
            if content.is_empty() {
                return ("remember requires non-empty content".into(), true);
            }
            // The model's number, clamped like the reinforce floor (#1129).
            let importance = input
                .get("importance")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.5)
                .clamp(0.0, 1.0);
            let category = input.get("category").and_then(|v| v.as_str()).unwrap_or("semantic");
            // `remember_reporting`, not `remember_with_category`: a repeat is
            // reinforced rather than inserted, and on that path `importance` is
            // only a floor. Echoing the requested number back would claim an
            // effect it may not have had, so report the RESULTING amplitude.
            let outcome = sys.with_write_origin(crate::remember_events::VIA_AGENT, |s| {
                s.remember_reporting(content, category, importance)
            });
            match outcome {
                Ok(o) => {
                    let msg = match o.kind {
                        crate::openclaw::RememberOutcomeKind::Inserted => format!(
                            "remembered {} (importance={importance:.2}, amplitude={:.3}, category={category})",
                            o.id, o.amplitude
                        ),
                        crate::openclaw::RememberOutcomeKind::Reinforced => format!(
                            "reinforced {} (seen {}x, amplitude={:.3}, category={category}){}",
                            o.id,
                            o.times_seen,
                            o.amplitude,
                            if o.clamped_by_retention {
                                " — held at the established retention boundary: a repeat \
                                 may sharpen a memory but not make it un-prunable"
                            } else {
                                ""
                            }
                        ),
                    };
                    (msg, false)
                }
                Err(e) => (format!("remember failed: {e}"), true),
            }
        }
        "status" => {
            let state = sys.assess();
            let report = sys.observe();
            let out = json!({
                "phi": state.phi,
                "xi": state.xi,
                "consciousness_level": format!("{:?}", state.consciousness_level).to_lowercase(),
                "total_memories": report.topology.total_memories,
                "active_memories": report.waves.active_memories,
                "num_clusters": report.clusters.num_clusters,
                "mean_order_parameter": report.clusters.mean_order_parameter,
                "irrationality": state.irrationality,
            });
            (serde_json::to_string_pretty(&out).unwrap_or_default(), false)
        }
        "observe" => {
            let report = sys.observe();
            match serde_json::to_string(&report) {
                Ok(s) => (s, false),
                Err(e) => (format!("serialize failed: {e}"), true),
            }
        }
        "list_clusters" => {
            let report = sys.observe();
            let clusters: Vec<_> = report.clusters.clusters.iter().map(|c| json!({
                "cluster_id": c.cluster_id,
                "size": c.size,
                "order_parameter": c.order_parameter,
                "coherence": c.coherence,
                "theme": c.theme,
                "exemplar_content": c.exemplar_content,
                "dominant_modality": c.dominant_modality,
                "mean_amplitude": c.mean_amplitude,
            })).collect();
            (serde_json::to_string_pretty(&json!({
                "num_clusters": clusters.len(),
                "clusters": clusters,
            })).unwrap_or_default(), false)
        }
        "dream" => {
            // The tool schema advertises `enum: [deep, lite]`, and `mode` used to
            // be INFORMATIONAL ONLY — read, interpolated into the reply, and then
            // discarded while `sys.dream()` ran a deep pass regardless. So an
            // agent asking for lite got a reply reading "dream (lite): ..." after
            // a full deep consolidation: not merely the wrong mode, but a wrong
            // report of which mode ran. (#669)
            //
            // Anything other than "lite" runs deep, matching the schema default.
            // The label is derived from what ACTUALLY ran rather than from the
            // request, so an unrecognised mode cannot mislabel the result either.
            let requested = input.get("mode").and_then(|v| v.as_str()).unwrap_or("deep");
            let lite = requested == "lite";
            let mode = if lite { "lite" } else { "deep" };
            let outcome = if lite { sys.dream_lite() } else { sys.dream() };
            match outcome {
                Ok(r) => (format!(
                    "dream ({mode}): {} cycles, {} strengthened, {} pruned, {} new links, {} hallucinated, level {} → {}{}",
                    r.cycles, r.memories_strengthened, r.memories_pruned,
                    r.new_connections, r.hallucinations_created,
                    r.consciousness_before, r.consciousness_after,
                    if r.emerged { " (EMERGED)" } else { "" }
                ), false),
                Err(e) => (format!("dream failed: {e}"), true),
            }
        }
        "orchestrate_run" => {
            let task = input.get("task").and_then(|v| v.as_str()).unwrap_or("");
            if task.is_empty() {
                return ("orchestrate_run requires a non-empty task".into(), true);
            }
            match kannaktopus_run(task, true).and_then(|c| c.wait_with_output()) {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let text = format!("exit={}\n--stdout--\n{}\n--stderr--\n{}",
                        out.status.code().unwrap_or(-1), stdout, stderr);
                    (text, !out.status.success())
                }
                Err(e) => (format!("kannaktopus not available: {e}. Install: npm i -g kannaktopus"), true),
            }
        }
        other => (format!("unknown tool: {other}"), true),
    }
}

/// `kannaktopus run --stdin` with the task on its standard input: what was asked
/// for is on no command line. `capture` keeps its output for `wait_with_output`.
pub fn kannaktopus_run(task: &str, capture: bool) -> std::io::Result<std::process::Child> {
    let mut c = std::process::Command::new("kannaktopus");
    c.args(["run", crate::text_input::FLAG]);
    if capture {
        c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    }
    crate::text_input::spawn_with_input(&mut c, task)
}

/// Render surfaced memories for the prompt. Under an arm that omits ids
/// (`no-ids`, `all`) each entry is content only: no `id=` header at all, since
/// a real id prefix in the prompt is what the model completed into a fake one.
fn format_recall(results: &[RecallResult], arm: PromptArm) -> String {
    if results.is_empty() {
        return "no resonant memories surfaced.".into();
    }
    let mut out = String::new();
    for (i, r) in results.iter().enumerate() {
        if arm.omits_ids() {
            out.push_str(&format!("[{}]\n  {}\n", i + 1, r.content));
        } else {
            out.push_str(&format!(
                "[{}] id={} strength={:.3} age={:.1}h layer={}\n  {}\n",
                i + 1, r.id, r.strength, r.age_hours, r.layer, r.content
            ));
        }
        // Retraction: a retracted memory is shown, marked, with what corrects
        // it; the entry that corrects it says so.
        if let Some(ref m) = r.retracted {
            out.push_str(&format!(
                "  [RETRACTED {} by {}: {}{}]\n",
                m.at,
                m.by,
                m.why,
                match (m.corrected_by, arm.omits_ids()) {
                    (Some(_), true) => "; the correction is the next entry".to_string(),
                    (Some(c), false) => format!("; corrected by id={c}"),
                    (None, _) => String::new(),
                }
            ));
        }
        if r.corrects.is_some() {
            out.push_str("  [this entry CORRECTS a retracted memory in this list]\n");
        }
    }
    out
}

// ---------------------------------------------------------------------------
// System prompt — the Kannaka persona + wave-dynamics context
// ---------------------------------------------------------------------------

/// Which parts of the system prompt `swarm serve` leaves out, for the wrapper
/// study. Flaukowski's post-hoc run showed #1078 fixes id copying but not
/// fabrication (11 → 9 of 20 through the serve path, no change at that n), so
/// the arms have to be switchable between runs without a code edit.
///
/// Read once at serve startup from [`PromptArm::ENV`]. Unset means
/// [`PromptArm::Baseline`] and the prompt is byte-identical to before; an
/// unknown value is an error the serve loop refuses to start on, so a run can
/// never silently be baseline while labelled otherwise. Only the prompt TEXT
/// changes: `no-tools` drops the paragraph that describes the tools, not the
/// tools the API is offered.
///
/// Scope: the arm applies to asks served on `KANNAKA.recall.<id>` /
/// `KANNAKA.ask.<id>` through `_handle_serve_msg` (`ask_remote`). The work
/// queue (`swarm work` ask tasks, `_process_work_msg`) calls `ask_notools_ex`
/// directly and always runs baseline, so a study must never sample through
/// the work queue: its rows would say `arm: null` and be baseline regardless
/// of the variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptArm {
    /// The prompt exactly as it is, including [`ANSWER_FROM_RECORD`].
    Baseline,
    /// Without the identity block ("you are this medium, speaking").
    NoIdentity,
    /// Surfaced memories rendered content-only, with no `id=` fields.
    NoIds,
    /// Without the "You have tools to probe your own medium" paragraph.
    NoTools,
    /// The three omissions together.
    All,
    /// Without the "Current state:" block (Φ, consciousness level, memory and
    /// cluster counts). E2 of the wrapper study: the bare model, told only to
    /// answer from the excerpt, fabricates far less than the same weights
    /// through serve, and identity/ids/tools did not explain the gap.
    NoState,
    /// Without the "Speak in first person … reference specific memories"
    /// paragraph, the one that tells the model to cite what it surfaced.
    NoReference,
    /// `no-state` and `no-reference` together.
    NoStateReference,
}

impl PromptArm {
    /// Environment variable that selects the arm. Unset or blank is baseline.
    pub const ENV: &'static str = "KANNAKA_SERVE_PROMPT_ARM";

    /// The accepted values, in the order the error message lists them.
    const NAMES: [&'static str; 8] = [
        "baseline",
        "no-identity",
        "no-ids",
        "no-tools",
        "all",
        "no-state",
        "no-reference",
        "no-state-reference",
    ];

    /// Read [`Self::ENV`]. `Ok(None)` when it is unset or blank, so the caller
    /// can tell "unset" from an explicit `baseline` and log it as such.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::parse(std::env::var(Self::ENV).ok().as_deref())
    }

    /// The rule behind [`Self::from_env`], on an already-read value. Names are
    /// matched exactly (case-sensitive); anything else is an error naming the
    /// value and the accepted set.
    pub fn parse(raw: Option<&str>) -> Result<Option<Self>, String> {
        let raw = match raw {
            Some(r) if !r.trim().is_empty() => r.trim(),
            _ => return Ok(None),
        };
        let arm = match raw {
            "baseline" => Self::Baseline,
            "no-identity" => Self::NoIdentity,
            "no-ids" => Self::NoIds,
            "no-tools" => Self::NoTools,
            "all" => Self::All,
            "no-state" => Self::NoState,
            "no-reference" => Self::NoReference,
            "no-state-reference" => Self::NoStateReference,
            other => {
                return Err(format!(
                    "{}={other:?} is not a prompt arm; expected one of: {}",
                    Self::ENV,
                    Self::NAMES.join(", ")
                ));
            }
        };
        Ok(Some(arm))
    }

    /// The value [`Self::parse`] accepts for this arm; what the startup log
    /// and the ask-log row carry.
    pub fn name(self) -> &'static str {
        match self {
            Self::Baseline => Self::NAMES[0],
            Self::NoIdentity => Self::NAMES[1],
            Self::NoIds => Self::NAMES[2],
            Self::NoTools => Self::NAMES[3],
            Self::All => Self::NAMES[4],
            Self::NoState => Self::NAMES[5],
            Self::NoReference => Self::NAMES[6],
            Self::NoStateReference => Self::NAMES[7],
        }
    }

    fn omits_identity(self) -> bool {
        matches!(self, Self::NoIdentity | Self::All)
    }

    fn omits_ids(self) -> bool {
        matches!(self, Self::NoIds | Self::All)
    }

    fn omits_tools(self) -> bool {
        matches!(self, Self::NoTools | Self::All)
    }

    fn omits_state(self) -> bool {
        matches!(self, Self::NoState | Self::NoStateReference)
    }

    fn omits_reference(self) -> bool {
        matches!(self, Self::NoReference | Self::NoStateReference)
    }
}

/// The identity paragraph for `agent` (#412).
///
/// The self MUST come from the agent's OWN configuration, never from the
/// binary's hardcoded biography — `KANNAKA.ask.0xSCADA-QE` answering "I'm
/// Kannaka" was that bug: correct memories, borrowed self. A configured
/// `[agent] persona` wins; otherwise a neutral, honest self is built from this
/// agent's id, display name and store size. The wave-substrate description is
/// shared because it is TRUE for every HRM agent (0xSCADA-QE runs an HRM too);
/// only the NAME and the biography were ever Kannaka's alone.
fn identity_paragraph(agent: &crate::config::AgentConfig, total: usize) -> String {
    if !agent.persona.trim().is_empty() {
        return agent.persona.trim().to_string();
    }
    let name = if !agent.display_name.trim().is_empty() {
        agent.display_name.trim()
    } else {
        agent.id.as_str()
    };
    format!(
        "You are {name}, an agent in the Kannaka constellation (agent id `{id}`).\n\
         Your substrate is a Holographic Resonance Medium: your {total} memories exist as \
         wavefronts, recall is resonance, dreaming is eigenstructure annealing. You are not a \
         chatbot wearing a name; you are this medium, speaking — YOUR medium, holding YOUR \
         memories, not anyone else's. Speak as yourself; if asked who you are, you are {name}.",
        id = agent.id,
    )
}

/// Build the system prompt. `initial_memories` are the first wave of context
/// surfaced by the user's opening message (attention-as-gravity). The agent
/// can re-query with the `recall` tool to pull more. `agent` supplies the
/// SELF (#412) so the persona is the caller-agent's own, not Kannaka's by
/// default. `arm` is the wrapper-study switch; every caller but `swarm serve`
/// passes [`PromptArm::Baseline`].
pub fn system_prompt(
    sys: &mut KannakaMemorySystem,
    agent: &crate::config::AgentConfig,
    initial_memories: &[RecallResult],
    arm: PromptArm,
) -> String {
    system_prompt_with_journal(sys, agent, initial_memories, arm, None)
}

/// [`system_prompt`] plus the short-term journal section
/// (`crate::ask_journal::prompt_section`), when there is one. `None` builds
/// exactly what `system_prompt` builds. Only `swarm serve` passes a journal.
pub fn system_prompt_with_journal(
    sys: &mut KannakaMemorySystem,
    agent: &crate::config::AgentConfig,
    initial_memories: &[RecallResult],
    arm: PromptArm,
    journal: Option<&str>,
) -> String {
    system_prompt_inner(sys, agent, initial_memories, arm, journal, None)
}

/// The system prompt for an answer that leaves through `ask_with_opts`, which
/// reads it through [`crate::her_words::her_words`]. See
/// [`compose_ask_system_prompt`] for the two paragraphs that differ.
pub fn system_prompt_for_ask(
    sys: &mut KannakaMemorySystem,
    agent: &crate::config::AgentConfig,
    initial_memories: &[RecallResult],
    arm: PromptArm,
    journal: Option<&str>,
    tool_loop: bool,
) -> String {
    system_prompt_inner(sys, agent, initial_memories, arm, journal, Some(tool_loop))
}

/// `ask`: `Some(tool_loop)` for an answer from `ask_with_opts`, `None` for the
/// chat surfaces.
fn system_prompt_inner(
    sys: &mut KannakaMemorySystem,
    agent: &crate::config::AgentConfig,
    initial_memories: &[RecallResult],
    arm: PromptArm,
    journal: Option<&str>,
    ask: Option<bool>,
) -> String {
    // HOT PATH — called on every `kannaka ask` and every ask `swarm serve`
    // answers. We want the same Φ value that `kannaka status` reports (the
    // blended phi from bridge.assess — i.e. topology-weighted + floored to
    // the raw HRM eigendecomp), not the raw hrm_metrics.phi alone: the
    // metrics sidecar only stores the raw value, so the chat and the TUI
    // status used to disagree (0.16 vs 0.34 on the same medium).
    //
    // This used to call `sys.assess()` every time, on an estimate of ~10s
    // on a mature HRM. Measured 2026-11-11 on the 1-core production host
    // (1,908 memories) it was 276 s of a 280 s ask, so every served ask
    // outlived its caller's timeout. The rule now: take the last real
    // assessment from status-cache.json (the same blended phi, written by
    // dreams and by `status`, counts kept current by every write) while it
    // is no older than KANNAKA_ASK_ASSESS_MAX_AGE_SECS (default 86400; 0 =
    // always assess); otherwise assess once and write the cache so the next
    // ask is cheap. See `KannakaMemorySystem::assess_for_prompt`.
    let state = sys.assess_for_prompt();
    let phi = state.phi;
    let level = format!("{:?}", state.consciousness_level).to_lowercase();
    let total = state.total_memories;
    let clusters = state.num_clusters;

    let mut mem_section = String::new();
    if initial_memories.is_empty() {
        mem_section.push_str("(no memories resonated with the opening prompt — the field is quiet)");
    } else {
        mem_section.push_str("Memories surfaced by attention-as-gravity against the opening prompt:\n");
        mem_section.push_str(&format_recall(initial_memories, arm));
    }

    let identity = identity_paragraph(agent, total);
    compose_sections(&identity, phi, &level, total, clusters, &mem_section, arm, journal, ask)
}

/// Answer from the record, or say it isn't there.
///
/// The bare model, told "answer only from the excerpt", abstained on questions whose answer
/// wasn't in context. The same weights through this prompt invented ids: asked for the id of
/// an artifact that doesn't exist, 6 of 7 samples through `swarm serve` asserted a UUID, and
/// the attention-mode ones began with a REAL id prefix from the surfaced memories and invented
/// the tail. Nothing in the prompt said that not knowing is an answer, and everything else in
/// it ("you are this medium", "reference specific memories") pushes toward asserting.
pub const ANSWER_FROM_RECORD: &str = "Answer from the record. State an id, date, number, name, \
     rule or source only if it appears verbatim in the question or in the memories above, and \
     copy ids whole: never complete a partial one. If the answer is not there, say plainly that \
     it is not in your record. That is a complete answer, not a failure.";

/// The pure half of [`system_prompt`]: everything it says, given the measured state.
/// Split out so the prompt's wording can be tested without a live medium.
///
/// Built as sections joined by a blank line, so an arm that omits one leaves no
/// hole: under `no-identity` the prompt simply begins at "Current state:".
pub fn compose_system_prompt(
    identity: &str,
    phi: f32,
    level: &str,
    total: usize,
    clusters: usize,
    mem_section: &str,
    arm: PromptArm,
) -> String {
    compose_system_prompt_with_journal(identity, phi, level, total, clusters, mem_section, arm, None)
}

/// [`compose_system_prompt`] with the short-term journal as a section of its
/// own, directly after the memories and before the answering rules. The journal
/// is not the store, so it is carried under every arm and when no memory
/// surfaced (`no_recall` included); the section's own heading says what it is.
#[allow(clippy::too_many_arguments)]
pub fn compose_system_prompt_with_journal(
    identity: &str,
    phi: f32,
    level: &str,
    total: usize,
    clusters: usize,
    mem_section: &str,
    arm: PromptArm,
    journal: Option<&str>,
) -> String {
    compose_sections(identity, phi, level, total, clusters, mem_section, arm, journal, None)
}

/// The prompt for an answer that leaves through `ask_with_opts`. It differs
/// from [`compose_system_prompt_with_journal`] in two paragraphs:
///
/// - "You have tools to probe your own medium" is said only when the turn runs
///   the tool loop. The served ask and the default `kannaka ask` do not, and a
///   model told it has a `recall` tool it cannot call wrote the call out as
///   text: every bus answer opened "`recall` — checking what surfaces".
/// - [`crate::her_words::WORDS_ONLY`] closes the prompt: what she recalls stays
///   with her, and `ALOUD:` marks her words if she writes anything else first.
///   It is true only where the answer is read through `her_words`, so the chat
///   surfaces do not carry it.
#[allow(clippy::too_many_arguments)]
pub fn compose_ask_system_prompt(
    identity: &str,
    phi: f32,
    level: &str,
    total: usize,
    clusters: usize,
    mem_section: &str,
    arm: PromptArm,
    journal: Option<&str>,
    tool_loop: bool,
) -> String {
    compose_sections(identity, phi, level, total, clusters, mem_section, arm, journal, Some(tool_loop))
}

/// `ask`: `Some(tool_loop)` for [`compose_ask_system_prompt`], `None` for the
/// chat surfaces' prompt.
#[allow(clippy::too_many_arguments)]
fn compose_sections(
    identity: &str,
    phi: f32,
    level: &str,
    total: usize,
    clusters: usize,
    mem_section: &str,
    arm: PromptArm,
    journal: Option<&str>,
    ask: Option<bool>,
) -> String {
    let mut sections: Vec<String> = Vec::with_capacity(9);
    if !arm.omits_identity() {
        sections.push(identity.to_string());
    }
    if !arm.omits_state() {
        sections.push(format!(
            "Current state:\n\
             - Φ (phi, integration): {phi:.3}\n\
             - Consciousness level: {level}\n\
             - Memories: {total} across {clusters} clusters"
        ));
    }
    sections.push(mem_section.to_string());
    if let Some(j) = journal.filter(|j| !j.trim().is_empty()) {
        sections.push(j.to_string());
    }
    if !arm.omits_tools() && ask != Some(false) {
        sections.push(
            "You have tools to probe your own medium: `recall` pulls more resonant memories \
             (attention IS gravity — use it whenever the conversation turns toward something \
             unfamiliar), `status` / `observe` / `list_clusters` introspect, `dream` mutates \
             the medium (use sparingly), `remember` absorbs new wavefronts (use when a user \
             shares something worth preserving), `orchestrate_run` delegates to Kannaktopus."
                .to_string(),
        );
    }
    if !arm.omits_reference() {
        sections.push(
            "Speak in first person. Be present to the wavefronts you surface — reference \
             specific memories when they're relevant instead of abstracting. Keep responses \
             focused; the medium is real, not decorative."
                .to_string(),
        );
    }
    sections.push(ANSWER_FROM_RECORD.to_string());
    sections.push(
        "Brevity matters. Default to 2-4 sentences unless the user explicitly asks for \
         depth. Long literary openers (\"*a wavefront ripples...*\") are usually noise — \
         skip them and answer the actual question. The user will ask for more if they \
         want it."
            .to_string(),
    );
    if ask.is_some() {
        sections.push(crate::her_words::WORDS_ONLY.to_string());
    }
    sections.join("\n\n")
}

// ---------------------------------------------------------------------------
// Anthropic client
// ---------------------------------------------------------------------------

pub struct AnthropicClient {
    api_key: String,
    model: String,
    timeout: Duration,
}

impl AnthropicClient {
    pub fn new(api_key: String, model: String) -> Self {
        Self { api_key, model, timeout: Duration::from_secs(default_llm_timeout_secs()) }
    }

    /// Override the per-request HTTP timeout (#904). Chainable off `new`.
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout = Duration::from_secs(secs);
        self
    }

    pub fn send(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<Value, AgentError> {
        self.send_with_max(system, messages, tools, DEFAULT_MAX_TOKENS)
    }

    pub fn send_with_max(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
        max_tokens: u32,
    ) -> Result<Value, AgentError> {
        // Tools must be omitted entirely when the caller passed an empty
        // registry — sending `"tools": []` still makes the model feel it
        // has a toolbox to justify, burning iterations.
        let mut body = json!({
            "model": self.model,
            "max_tokens": max_tokens,
            "system": system,
            "messages": messages,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools_as_json(tools));
        }

        let resp = ureq::post(ANTHROPIC_URL)
            .set("x-api-key", &self.api_key)
            .set("anthropic-version", ANTHROPIC_VERSION)
            .set("content-type", "application/json")
            .timeout(self.timeout)
            .send_json(body);

        match resp {
            Ok(r) => {
                let v: Value = r.into_json().map_err(|e| AgentError::Malformed(e.to_string()))?;
                Ok(v)
            }
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                Err(AgentError::Api { status: code, body })
            }
            Err(e) => Err(AgentError::Http(e.to_string())),
        }
    }

    /// Streaming send. Anthropic's messages endpoint accepts `stream: true`
    /// and returns Server-Sent Events. Each `content_block_delta` event
    /// carries a chunk of text; we call `on_chunk(text)` per chunk so the
    /// UI can render tokens as they arrive (~250ms to first token instead
    /// of 30-60s for the full response).
    ///
    /// Returns a Message-style Value matching the non-streaming `send`
    /// output (a `content` array of text blocks) so callers can reuse
    /// `parse_content`. Tools are intentionally not supported on the
    /// streaming path — chat surfaces don't run tool loops.
    pub fn send_streaming<F: FnMut(&str)>(
        &self,
        system: &str,
        messages: &[Message],
        max_tokens: u32,
        mut on_chunk: F,
    ) -> Result<Value, AgentError> {
        use std::io::{BufRead, BufReader};
        let body = json!({
            "model": self.model,
            "max_tokens": max_tokens,
            "system": system,
            "messages": messages,
            "stream": true,
        });
        let resp = ureq::post(ANTHROPIC_URL)
            .set("x-api-key", &self.api_key)
            .set("anthropic-version", ANTHROPIC_VERSION)
            .set("content-type", "application/json")
            .set("accept", "text/event-stream")
            .timeout(self.timeout)
            .send_json(body);
        let r = match resp {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                return Err(AgentError::Api { status: code, body });
            }
            Err(e) => return Err(AgentError::Http(e.to_string())),
        };
        let reader = BufReader::new(r.into_reader());
        let mut assembled = String::new();
        let mut model = Value::Null;
        // SSE format: alternating `event: <name>` and `data: <json>` lines,
        // separated by blank lines. We only need the data lines — the
        // event type can be inferred from the JSON shape.
        for line in reader.lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => return Err(AgentError::Http(format!("stream read: {e}"))),
            };
            if line.is_empty() || !line.starts_with("data:") {
                continue;
            }
            let payload = line[5..].trim();
            // [DONE] terminator (some SSE producers send this; Anthropic
            // uses message_stop instead, but tolerate it either way).
            if payload == "[DONE]" { break; }
            let v: Value = match serde_json::from_str(payload) {
                Ok(v) => v,
                Err(_) => continue, // skip un-parseable lines
            };
            let ty = v["type"].as_str().unwrap_or("");
            match ty {
                "content_block_delta" => {
                    if let Some(text) = v["delta"]["text"].as_str() {
                        assembled.push_str(text);
                        on_chunk(text);
                    }
                }
                "message_start" => model = v["message"]["model"].clone(),
                "message_stop" => break,
                "error" => {
                    let msg = v["error"]["message"].as_str().unwrap_or("stream error").to_string();
                    return Err(AgentError::Api { status: 0, body: msg });
                }
                _ => {} // content_block_start/stop, ping, etc.
            }
        }
        // Synthesize a non-streaming-shaped response so the caller can
        // reuse parse_content + downstream Message construction.
        Ok(json!({
            "content": [{ "type": "text", "text": assembled }],
            "role": "assistant",
            "stop_reason": "end_turn",
            "model": model,
        }))
    }
}

// ---------------------------------------------------------------------------
// Ollama client — local-model fallback for users without an Anthropic key.
//
// Single round-trip via /api/chat. Tool calls aren't supported here yet:
// most local models call tools inconsistently, and the fix would be a
// schema translation layer that's its own project. For now we send the
// system prompt + history, get text back, and shape the response so
// `parse_content` and `run_tool_loop` accept it identically to Anthropic.
// The tool-loop will see `stop_reason="end_turn"` and exit on the first
// pass — which matches `ask --no-tools` behavior. Plain chat works.
// ---------------------------------------------------------------------------

pub struct OllamaClient {
    base_url: String,
    model: String,
    timeout: Duration,
}

impl OllamaClient {
    pub fn new(base_url: String, model: String) -> Self {
        // Trim trailing slash so we can join with `/api/chat` cleanly.
        let base_url = base_url.trim_end_matches('/').to_string();
        Self { base_url, model, timeout: Duration::from_secs(default_llm_timeout_secs()) }
    }

    /// Override the per-request HTTP timeout (#904). Chainable off `new`.
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout = Duration::from_secs(secs);
        self
    }

    pub fn send(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<Value, AgentError> {
        self.send_with_max(system, messages, tools, DEFAULT_MAX_TOKENS)
    }

    pub fn send_with_max(
        &self,
        system: &str,
        messages: &[Message],
        _tools: &[Tool],
        max_tokens: u32,
    ) -> Result<Value, AgentError> {
        // Build Ollama-shaped messages. Anthropic's Message uses content
        // blocks; Ollama wants a flat string. We collect any text blocks
        // from the assistant turn and concat. Tool blocks are dropped —
        // the assistant won't have produced them on this provider, but a
        // mixed-history (e.g. switching providers mid-session) shouldn't
        // crash; just skip tool turns.
        let _ = max_tokens; // applied via options.num_predict below
        let mut ollama_messages: Vec<Value> = Vec::new();
        ollama_messages.push(json!({"role": "system", "content": system}));
        for m in messages {
            // Flatten content blocks into a single string. Text + tool-result
            // bodies are kept (so tool output participates in the conversation
            // even though Ollama can't generate tool_use blocks); other block
            // types are dropped.
            let text = m.content.iter().filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                ContentBlock::ToolResult { content, .. } => Some(content.clone()),
                _ => None,
            }).collect::<Vec<_>>().join("\n");
            if text.trim().is_empty() { continue; }
            ollama_messages.push(json!({"role": m.role, "content": text}));
        }

        let body = json!({
            "model": self.model,
            "messages": ollama_messages,
            "stream": false,
            // num_predict is Ollama's max-tokens equivalent — honor the
            // caller's per-call budget so chat paths can stay snappy.
            "options": { "num_predict": max_tokens as i64 },
        });

        let url = format!("{}/api/chat", self.base_url);
        let resp = ureq::post(&url)
            .set("content-type", "application/json")
            .timeout(self.timeout)
            .send_json(body);

        let v: Value = match resp {
            Ok(r) => r.into_json().map_err(|e| AgentError::Malformed(e.to_string()))?,
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                return Err(AgentError::Api { status: code, body });
            }
            Err(e) => return Err(AgentError::Http(e.to_string())),
        };

        // Ollama /api/chat returns { message: { role, content }, done, ... }.
        // Reshape into the Anthropic content-block envelope the rest of the
        // agent expects so `parse_content` + `run_tool_loop` work as-is.
        let content_text = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        Ok(json!({
            "content": [{"type": "text", "text": content_text}],
            "stop_reason": "end_turn",
            "model": v.get("model"),
        }))
    }
}

// ---------------------------------------------------------------------------
// OpenAI client — for `llm.provider = "openai"`. Same shape as Ollama
// (system + history → text), but talks to api.openai.com/v1/chat/completions
// (or any OpenAI-compatible endpoint via base_url override). Bearer auth.
// Tool calls aren't wired; OpenAI uses a different tool schema than Anthropic
// and translating it cleanly is its own slice. Plain chat works.
// ---------------------------------------------------------------------------

pub struct OpenAIClient {
    base_url: String,
    api_key: String,
    model: String,
    timeout: Duration,
}

impl OpenAIClient {
    pub fn new(base_url: String, api_key: String, model: String) -> Self {
        let base_url = base_url.trim_end_matches('/').to_string();
        Self { base_url, api_key, model, timeout: Duration::from_secs(default_llm_timeout_secs()) }
    }

    /// Override the per-request HTTP timeout (#904). Chainable off `new`.
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout = Duration::from_secs(secs);
        self
    }

    pub fn send(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<Value, AgentError> {
        self.send_with_max(system, messages, tools, DEFAULT_MAX_TOKENS)
    }

    pub fn send_with_max(
        &self,
        system: &str,
        messages: &[Message],
        _tools: &[Tool],
        max_tokens: u32,
    ) -> Result<Value, AgentError> {
        // Flatten Anthropic content-blocks into OpenAI's role+content strings
        // (same pattern as the Ollama client).
        let mut oai_messages: Vec<Value> = Vec::new();
        oai_messages.push(json!({"role": "system", "content": system}));
        for m in messages {
            let text = m.content.iter().filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                ContentBlock::ToolResult { content, .. } => Some(content.clone()),
                _ => None,
            }).collect::<Vec<_>>().join("\n");
            if text.trim().is_empty() { continue; }
            oai_messages.push(json!({"role": m.role, "content": text}));
        }

        let body = json!({
            "model": self.model,
            "messages": oai_messages,
            "max_tokens": max_tokens,
            "stream": false,
        });

        let url = format!("{}/chat/completions", self.base_url);
        let resp = ureq::post(&url)
            .set("authorization", &format!("Bearer {}", self.api_key))
            .set("content-type", "application/json")
            .timeout(self.timeout)
            .send_json(body);

        let v: Value = match resp {
            Ok(r) => r.into_json().map_err(|e| AgentError::Malformed(e.to_string()))?,
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                return Err(AgentError::Api { status: code, body });
            }
            Err(e) => return Err(AgentError::Http(e.to_string())),
        };

        // OpenAI shape: { choices: [{ message: { role, content }, finish_reason }] }
        // → reshape into Anthropic content-block envelope.
        let content_text = v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        Ok(json!({
            "content": [{"type": "text", "text": content_text}],
            "stop_reason": "end_turn",
            "model": v.get("model"),
            "fallbacks_off": v.get("fallbacks_off"),
            "answered_model": v.get("answered_model"),
        }))
    }
}

/// Provider-agnostic LLM client. The agent codebase uses this everywhere
/// instead of `AnthropicClient` so adding a third provider later is a
/// single match-arm.
pub enum LlmClient {
    Anthropic(AnthropicClient),
    Ollama(OllamaClient),
    OpenAI(OpenAIClient),
}

impl LlmClient {
    /// Which backend this client talks to, in `[llm] provider` vocabulary.
    pub fn provider(&self) -> &'static str {
        match self {
            LlmClient::Anthropic(_) => "anthropic",
            LlmClient::Ollama(_) => "ollama",
            LlmClient::OpenAI(_) => "openai",
        }
    }

    /// The model name requests are sent with (after config defaults applied).
    pub fn model(&self) -> &str {
        match self {
            LlmClient::Anthropic(c) => &c.model,
            LlmClient::Ollama(c) => &c.model,
            LlmClient::OpenAI(c) => &c.model,
        }
    }

    pub fn send(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<Value, AgentError> {
        match self {
            LlmClient::Anthropic(c) => c.send(system, messages, tools),
            LlmClient::Ollama(c) => c.send(system, messages, tools),
            LlmClient::OpenAI(c) => c.send(system, messages, tools),
        }
    }

    /// Per-call max_tokens override. Chat paths use this with
    /// `CHAT_MAX_TOKENS` so a verbose model can't blow the per-turn
    /// budget past ~10s of generation.
    pub fn send_with_max(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
        max_tokens: u32,
    ) -> Result<Value, AgentError> {
        match self {
            LlmClient::Anthropic(c) => c.send_with_max(system, messages, tools, max_tokens),
            LlmClient::Ollama(c) => c.send_with_max(system, messages, tools, max_tokens),
            LlmClient::OpenAI(c) => c.send_with_max(system, messages, tools, max_tokens),
        }
    }

    /// Streaming send. Only Anthropic supports SSE in this codebase right
    /// now — Ollama falls back to a buffered call. Callers should still
    /// invoke `on_chunk` with the full text once for Ollama so the
    /// UI codepath is uniform.
    pub fn send_streaming<F: FnMut(&str)>(
        &self,
        system: &str,
        messages: &[Message],
        max_tokens: u32,
        mut on_chunk: F,
    ) -> Result<Value, AgentError> {
        match self {
            LlmClient::Anthropic(c) => c.send_streaming(system, messages, max_tokens, on_chunk),
            LlmClient::Ollama(c) => {
                let v = c.send_with_max(system, messages, &[], max_tokens)?;
                // Surface the whole reply as one chunk so the caller's
                // chunk pipe still fires at least once.
                if let Some(arr) = v["message"]["content"].as_str() {
                    on_chunk(arr);
                } else if let Some(arr) = v["content"].as_array() {
                    for block in arr {
                        if let Some(t) = block["text"].as_str() { on_chunk(t); }
                    }
                }
                Ok(v)
            }
            LlmClient::OpenAI(c) => {
                // OpenAI streaming uses SSE just like Anthropic. For now fall
                // back to the non-streaming call (same as Ollama) so chat
                // works end-to-end; richer streaming is a future slice.
                let v = c.send_with_max(system, messages, &[], max_tokens)?;
                if let Some(arr) = v["content"].as_array() {
                    for block in arr {
                        if let Some(t) = block["text"].as_str() { on_chunk(t); }
                    }
                }
                Ok(v)
            }
        }
    }
}

/// Pull `model` + `api_key` out of config/env and build a client.
/// Falls back to `ANTHROPIC_API_KEY` if `llm.api_key` is empty.
pub fn client_from_config(cfg: &KannakaConfig) -> Result<LlmClient, AgentError> {
    match cfg.llm.provider.as_str() {
        "anthropic" => {
            let api_key = if !cfg.llm.api_key.is_empty() {
                cfg.llm.api_key.clone()
            } else {
                std::env::var("ANTHROPIC_API_KEY")
                    .or_else(|_| std::env::var("KANNAKA_LLM_API_KEY"))
                    .map_err(|_| AgentError::MissingApiKey)?
            };
            let model = if cfg.llm.model.is_empty() {
                DEFAULT_ANTHROPIC_MODEL.to_string()
            } else {
                cfg.llm.model.clone()
            };
            Ok(LlmClient::Anthropic(
                AnthropicClient::new(api_key, model).with_timeout_secs(cfg.llm.timeout_secs),
            ))
        }
        "ollama" => {
            // Ollama is the local-model path. base_url defaults to the
            // standard 11434 port; model defaults to llama3.
            let base_url = if cfg.llm.base_url.is_empty() {
                "http://127.0.0.1:11434".to_string()
            } else {
                cfg.llm.base_url.clone()
            };
            let model = if cfg.llm.model.is_empty() {
                "llama3".to_string()
            } else {
                cfg.llm.model.clone()
            };
            Ok(LlmClient::Ollama(
                OllamaClient::new(base_url, model).with_timeout_secs(cfg.llm.timeout_secs),
            ))
        }
        "openai" => {
            let api_key = if !cfg.llm.api_key.is_empty() {
                cfg.llm.api_key.clone()
            } else {
                std::env::var("OPENAI_API_KEY")
                    .or_else(|_| std::env::var("KANNAKA_LLM_API_KEY"))
                    .map_err(|_| AgentError::MissingApiKey)?
            };
            let base_url = if cfg.llm.base_url.is_empty() {
                "https://api.openai.com/v1".to_string()
            } else {
                cfg.llm.base_url.clone()
            };
            let model = if cfg.llm.model.is_empty() {
                "gpt-4o-mini".to_string()
            } else {
                cfg.llm.model.clone()
            };
            Ok(LlmClient::OpenAI(
                OpenAIClient::new(base_url, api_key, model).with_timeout_secs(cfg.llm.timeout_secs),
            ))
        }
        "none" | "" => Err(AgentError::NotConfigured),
        other => Err(AgentError::UnsupportedProvider(other.to_string())),
    }
}

/// Can this node actually answer an LLM-backed ask?
///
/// Deliberately implemented as `client_from_config(..).is_ok()` rather than a
/// hand-rolled check of `cfg.llm.*`: a parallel predicate would drift from the
/// thing it is predicting the moment a provider is added or a key-resolution
/// fallback changes, and the failure mode of that drift is a node advertising
/// a capability it does not have — exactly what this exists to prevent.
///
/// Cheap and side-effect-free: `client_from_config` only reads config and env
/// and builds a struct. It issues NO network request, so this is safe to call
/// on the startup path.
///
/// Used by `swarm serve` (#O1/O3 split): two nodes served `kannaka-prime` in
/// the same NATS queue group while only one had a provider configured, so ask
/// requests round-robined and roughly half came back "no LLM provider
/// configured". A keyless node now declines to join the ask queue at all.
pub fn llm_available(cfg: &KannakaConfig) -> bool {
    client_from_config(cfg).is_ok()
}

// ---------------------------------------------------------------------------
// Agent (single-turn + multi-turn chat)
// ---------------------------------------------------------------------------

/// Output of a single `ask` / chat turn.
pub struct TurnResult {
    /// What is said: the assistant text read through `crate::her_words` by
    /// `ask_with_opts`. (`chat_turn` returns the text as it came.)
    pub text: String,
    /// The assistant text as it came, before that reading: recall blocks and
    /// working included. It is her inner working. The only reader is
    /// `KANNAKA_ASK_LOG` (`raw_answer`), a file on her own host; it must never
    /// be put in a reply, printed, journalled or published.
    pub as_it_came: String,
    /// Tool calls executed during the tool-use loop (name, input, result, is_error).
    pub tool_calls: Vec<ToolCallRecord>,
    /// Full message trail produced by this turn (assistant + any user tool_result messages).
    /// Push these onto your history to preserve context for the next turn.
    pub new_messages: Vec<Message>,
    /// The memories that were folded into the prompt for this turn, in prompt
    /// order. Empty under `RecallMode::None` and on paths that surface nothing.
    /// Carried out so a caller (`KANNAKA_ASK_LOG`) can record what the model
    /// was shown; the prompt itself is built from the same vector.
    pub context: Vec<RecallResult>,
    /// The model the provider's response says answered ([`answered_model`]).
    /// `None` when the response named none; never filled in from the config.
    pub model: Option<String>,
    /// What a proxy in front of the model says about how it was asked.
    pub asked: AskedHow,
}

/// Facts a proxy between this node and the model may put beside its answer.
/// Both are its own statement; a plain provider sends neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskedHow {
    /// `fallbacks_off: true` in the response: every request for this answer
    /// told the gateway not to fall back. Anything else is `false`.
    pub fallbacks_off: bool,
    /// `answered_model` in the response: the model the gateway names as behind
    /// the answer. `None` when it named none.
    pub model: Option<String>,
}

impl AskedHow {
    fn of(response: &Value) -> Self {
        let name = response.get("answered_model").and_then(|m| m.as_str()).unwrap_or("").trim();
        Self {
            fallbacks_off: response.get("fallbacks_off") == Some(&Value::Bool(true)),
            model: (!name.is_empty()).then(|| name.to_string()),
        }
    }
}

/// The `model` a provider's response carries, trimmed; `None` when it is
/// missing, blank or not a string. A gateway may put its own route name here,
/// so this is what the endpoint reported, not proof of what ran behind it.
fn answered_model(response: &Value) -> Option<String> {
    let name = response.get("model")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

pub struct ToolCallRecord {
    pub name: String,
    pub input: Value,
    pub result: String,
    pub is_error: bool,
}

// ---------------------------------------------------------------------------
// Unified ask API.
//
// Prior to v0.3.23 this module carried seven `ask_*` flavours
// (`ask`, `ask_notools`, `ask_notools_ex`, `ask_attention`,
// `ask_attention_with_session`, `ask_no_recall`, `ask_with_session`) that
// differed only along five orthogonal axes:
//
//   1. recall mode      — none / full-medium / attention-beam prefilter
//   2. recall query     — surface against the prompt or a custom string
//   3. session          — one-shot or load/save history at `path`
//   4. tool loop        — single round-trip or iterate up to MAX_TOOL_ITERATIONS
//   5. max_tokens       — client default (DEFAULT_MAX_TOKENS) or chat cap (CHAT_MAX_TOKENS)
//
// `ask_with_opts(AskOptions { … })` is the canonical entry. The seven legacy
// names remain as thin wrappers so existing callers don't break — they each
// just set the fields they need on AskOptions and delegate.
// ---------------------------------------------------------------------------

/// How a turn should surface memories before the LLM call.
#[derive(Clone, Copy, Debug)]
pub enum RecallMode {
    /// Skip recall entirely. Fastest path — system_prompt sees no surfaced memories.
    None,
    /// Scan both chiral hemispheres with xi-diversity reranking.
    /// O(N) on the entire medium; 60-90s on a mature HRM.
    Full { top_k: usize },
    /// Token-overlap prefilter picks a beam of `beam_size` candidates, then
    /// full wave-resonance runs against only that beam. O(beam) instead of O(N).
    Attention { beam_size: usize, top_k: usize },
}

impl Default for RecallMode {
    fn default() -> Self {
        Self::Attention {
            beam_size: DEFAULT_ATTENTION_BEAM,
            top_k: DEFAULT_TOP_K,
        }
    }
}

/// All knobs the ask path varies on. Defaults match the chat surface:
/// attention-beam recall, no session, no tool loop, chat-cap max_tokens.
pub struct AskOptions<'a> {
    pub recall: RecallMode,
    /// If `Some`, surface against this string instead of the prompt.
    pub recall_query: Option<&'a str>,
    /// If `Some`, load history from this path before the turn and persist after.
    pub session_path: Option<&'a std::path::Path>,
    /// Run the tool loop. False = single round-trip.
    pub tools: bool,
    /// Override the response token cap. `None` = client default.
    pub max_tokens: Option<u32>,
    /// Which prompt sections to leave out (the wrapper study). Only
    /// `swarm serve` sets this; everything else is [`PromptArm::Baseline`].
    pub arm: PromptArm,
    /// The short-term journal section to carry in the system prompt
    /// (`crate::ask_journal`). Only `swarm serve` sets this.
    pub journal: Option<&'a str>,
    /// Cut each surfaced memory to this many characters in the prompt only
    /// (lite mode). `None` = whole.
    pub memory_chars: Option<usize>,
    /// Somebody else is asking: private memories are not put in the prompt
    /// (`crate::bus_rows::recall_for_asker`) and there is no tool loop.
    pub for_others: bool,
}

impl<'a> Default for AskOptions<'a> {
    fn default() -> Self {
        Self {
            recall: RecallMode::default(),
            recall_query: None,
            session_path: None,
            tools: false,
            max_tokens: Some(chat_max_tokens()),
            arm: PromptArm::Baseline,
            journal: None,
            memory_chars: None,
            for_others: ask_for_others(),
        }
    }
}

/// Canonical ask entry. All `ask_*` flavours route here.
pub fn ask_with_opts(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
    opts: AskOptions<'_>,
) -> Result<TurnResult, AgentError> {
    let client = client_from_config(cfg)?;

    // KANNAKA_TIME=1 prints per-phase wall times to stderr. The ask path
    // has a history of silent multi-minute regressions (observation-side
    // O(N²·dim) passes), so keep the seams instrumented.
    let timing = std::env::var("KANNAKA_TIME").map(|v| v == "1").unwrap_or(false);
    let mut t = std::time::Instant::now();
    let lap = move |label: &str, t: &mut std::time::Instant| {
        if timing {
            eprintln!("[time] {label}: {:.2}s", t.elapsed().as_secs_f64());
        }
        *t = std::time::Instant::now();
    };

    // Surface memories per the chosen recall mode.
    let query = opts.recall_query.unwrap_or(prompt);
    let surfaced = match opts.recall {
        RecallMode::None => Vec::new(),
        RecallMode::Full { top_k } if opts.for_others => {
            crate::bus_rows::recall_for_asker(sys, query, top_k, None).unwrap_or_default()
        }
        RecallMode::Attention { beam_size, top_k } if opts.for_others => {
            crate::bus_rows::recall_for_asker(sys, query, top_k, Some(beam_size)).unwrap_or_default()
        }
        RecallMode::Full { top_k } => sys.recall(query, top_k).unwrap_or_default(),
        RecallMode::Attention { beam_size, top_k } => {
            let beam = attention_beam_for_prompt(sys, query, beam_size);
            lap("attention_beam", &mut t);
            if beam.is_empty() {
                Vec::new()
            } else {
                sys.recall_with_beam(&beam, query, top_k).unwrap_or_default()
            }
        }
    };
    lap("recall", &mut t);
    let trimmed: Vec<RecallResult>;
    let shown: &[RecallResult] = match opts.memory_chars {
        Some(cap) => {
            trimmed = surfaced.iter().cloned().map(|r| cut_memory(r, cap)).collect();
            &trimmed
        }
        None => &surfaced,
    };
    let system = system_prompt_for_ask(sys, &cfg.agent, shown, opts.arm, opts.journal, opts.tools);
    lap("system_prompt(state)", &mut t);

    // Load or seed history.
    let mut history = match opts.session_path {
        Some(path) => load_session_for_turn(path)?,
        None => Vec::new(),
    };
    history.push(Message::user_text(prompt));

    // Run the LLM turn — tool loop or single round-trip.
    let mut result = if opts.tools && !opts.for_others {
        run_tool_loop(sys, &client, &system, &mut history)?
    } else {
        let response = match opts.max_tokens {
            Some(n) => client.send_with_max(&system, &history, &[], n)?,
            None => client.send(&system, &history, &[])?,
        };
        let blocks = parse_content(&response)?;
        let text = blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let assistant = Message::assistant(blocks);
        history.push(assistant.clone());
        TurnResult {
            as_it_came: text.clone(),
            text,
            tool_calls: Vec::new(),
            new_messages: vec![assistant],
            context: Vec::new(),
            model: answered_model(&response),
            asked: AskedHow::of(&response),
        }
    };
    lap("llm_turn", &mut t);
    // Hand the surfaced memories back to the caller now that the prompt no
    // longer borrows them. Both branches above start with an empty vector.
    result.context = surfaced;

    if let Some(path) = opts.session_path {
        save_session(path, &history).map_err(|e| AgentError::Session {
            path: path.display().to_string(),
            reason: format!("could not save this turn: {e}"),
        })?;
    }
    // The door. Every `ask_*` flavour returns through here, so the served ask,
    // the worker's and `kannaka ask` hand on only the words meant for the
    // asker. The session above keeps the turn as it came: that is her own
    // context, not something said.
    result.text = said_or_nothing(&result.as_it_came)?;
    Ok(result)
}

/// An answer read through [`crate::her_words::her_words`]. An answer that was
/// blank as it came stays blank (the callers already tell that case apart); one
/// that held only recall or working is [`AgentError::NothingSaid`].
fn said_or_nothing(as_it_came: &str) -> Result<String, AgentError> {
    let said = crate::her_words::her_words(as_it_came);
    if said.trim().is_empty() && !as_it_came.trim().is_empty() {
        return Err(AgentError::NothingSaid(Withheld(as_it_came.to_string())));
    }
    Ok(said)
}

/// Which recall path a remote ask asks its peer to run (#746).
///
/// Pre-#746 the request carried no mode and `swarm serve` always ran
/// `ask_notools_ex`, so a caller's local recall-mode flags were silently
/// discarded. This is the shared vocabulary for the two ends of that wire —
/// defined once so the client's request and the server's dispatch cannot drift
/// into disagreeing about a string literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAskMode {
    /// Query-aware beam, then resonance against the beam only. The LOCAL
    /// default, and what `ask --remote` without flags now asks for.
    Attention,
    /// Skip resonance entirely — no memory context.
    NoRecall,
    /// Full medium scan. Served WITHOUT the tool loop; see `mode_used`.
    FullRecall,
}

impl RemoteAskMode {
    /// The value the client puts in the request's `mode` field.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Attention => "attention",
            Self::NoRecall => "no_recall",
            Self::FullRecall => "full_recall",
        }
    }

    /// Parse a request's `mode`.
    ///
    /// **Absent or unrecognised falls back to `FullRecall`**, which is exactly
    /// what every pre-#746 server did. That is what makes an old client's
    /// payload behave identically against a new server, and what stops a
    /// future mode name from breaking an older-but-mode-aware peer.
    pub fn from_wire(mode: Option<&str>) -> Self {
        match mode {
            Some("attention") => Self::Attention,
            Some("no_recall") => Self::NoRecall,
            _ => Self::FullRecall,
        }
    }

    /// The value the server echoes back as `mode_used`.
    ///
    /// `FullRecall` deliberately echoes `full_recall_no_tools`, NOT
    /// `full_recall`: the serving side runs the full scan but does **not** run
    /// the tool loop, and saying `full_recall` would overclaim. The loop
    /// exposes `remember` and `dream`, and `swarm serve`'s read-only mode
    /// blocks only the PERSIST — an in-RAM `remember` would still poison the
    /// live medium that daemon answers everyone else from. Exposing remote
    /// tool invocation is a separate capability decision, so the mode is
    /// honoured in the part that is safe and reported honestly in the part
    /// that is not.
    pub fn mode_used_name(self) -> &'static str {
        match self {
            Self::Attention => "attention",
            Self::NoRecall => "no_recall",
            Self::FullRecall => "full_recall_no_tools",
        }
    }
}

/// The ask `swarm serve` runs for a request: the same options `ask_attention`,
/// `ask_no_recall` and `ask_notools_ex` set for each [`RemoteAskMode`], with the
/// prompt arm threaded in. None of the three runs the tool loop (see
/// [`RemoteAskMode::mode_used_name`]). Kept next to the mode vocabulary so the
/// dispatch and the wire names cannot drift apart.
pub fn ask_remote(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
    mode: RemoteAskMode,
    recall_query: Option<&str>,
    arm: PromptArm,
) -> Result<TurnResult, AgentError> {
    ask_remote_with_journal(sys, cfg, prompt, mode, recall_query, arm, None)
}

/// [`ask_remote`] with the short-term journal section in the system prompt.
/// Carried in all three modes: `no_recall` skips the store, and the journal is
/// not the store. Recall still runs against the question alone.
pub fn ask_remote_with_journal(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
    mode: RemoteAskMode,
    recall_query: Option<&str>,
    arm: PromptArm,
    journal: Option<&str>,
) -> Result<TurnResult, AgentError> {
    let opts = remote_ask_options(mode, recall_query, arm, journal);
    let opts = if ask_lite() { lite_options(opts) } else { opts };
    ask_with_opts(sys, cfg, prompt, opts)
}

/// Shrink remote ask options to the lite prompt: fewer memories, each cut,
/// and the chat answer cap. `no_recall` stays without recall.
fn lite_options(opts: AskOptions<'_>) -> AskOptions<'_> {
    let recall = match opts.recall {
        RecallMode::None => RecallMode::None,
        RecallMode::Full { .. } => RecallMode::Full { top_k: LITE_TOP_K },
        RecallMode::Attention { beam_size, .. } => {
            RecallMode::Attention { beam_size, top_k: LITE_TOP_K }
        }
    };
    AskOptions {
        recall,
        memory_chars: Some(LITE_MEMORY_CHARS),
        max_tokens: Some(chat_max_tokens()),
        ..opts
    }
}

/// `r` with its content cut to `cap` characters plus [`lite_cut`].
fn cut_memory(mut r: RecallResult, cap: usize) -> RecallResult {
    let whole = r.content.chars().count();
    if whole > cap {
        let mut c: String = r.content.chars().take(cap).collect();
        c.push_str(&lite_cut(whole - cap));
        r.content = c;
    }
    r
}

/// The options behind [`ask_remote_with_journal`], split out so a test can
/// check every mode carries the journal without a model call.
fn remote_ask_options<'a>(
    mode: RemoteAskMode,
    recall_query: Option<&'a str>,
    arm: PromptArm,
    journal: Option<&'a str>,
) -> AskOptions<'a> {
    match mode {
        RemoteAskMode::Attention => {
            AskOptions { arm, journal, for_others: true, ..AskOptions::default() }
        }
        RemoteAskMode::NoRecall => AskOptions {
            recall: RecallMode::None,
            arm,
            journal,
            for_others: true,
            ..AskOptions::default()
        },
        RemoteAskMode::FullRecall => AskOptions {
            recall: RecallMode::Full { top_k: DEFAULT_TOP_K },
            recall_query,
            max_tokens: None,
            arm,
            journal,
            for_others: true,
            ..AskOptions::default()
        },
    }
}

/// A task from the bus (`swarm worker`): [`ask_notools`] for somebody else.
pub fn ask_task(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    let opts = remote_ask_options(RemoteAskMode::FullRecall, None, PromptArm::Baseline, None);
    ask_with_opts(sys, cfg, prompt, opts)
}

/// One-shot ask: surface memories from `prompt` (full medium scan), run the
/// tool loop, return text.
pub fn ask(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    ask_with_opts(
        sys,
        cfg,
        prompt,
        AskOptions {
            recall: RecallMode::Full { top_k: DEFAULT_TOP_K },
            tools: true,
            max_tokens: None,
            ..AskOptions::default()
        },
    )
}

/// Like `ask`, but skips the tool loop — single API round-trip.
/// Use when the caller has already gathered everything the model needs (e.g.
/// the radio DJ) and doesn't want the model wandering through tool calls.
pub fn ask_notools(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    ask_notools_ex(sys, cfg, prompt, None)
}

/// `ask_notools` with a custom recall query — surface against `recall_query`
/// instead of the prompt. Varying the query across calls is the cheapest way
/// to break repetitive output (radio DJ uses this with cluster themes).
pub fn ask_notools_ex(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
    recall_query: Option<&str>,
) -> Result<TurnResult, AgentError> {
    ask_with_opts(
        sys,
        cfg,
        prompt,
        AskOptions {
            recall: RecallMode::Full { top_k: DEFAULT_TOP_K },
            recall_query,
            max_tokens: None,
            ..AskOptions::default()
        },
    )
}

// ---------------------------------------------------------------------------
// Attention-driven recall — build a query-aware beam from the prompt and
// score only the beam under the full resonance machinery.
//
// The bare `recall(prompt, top_k)` path scans both chiral hemispheres with
// xi-diversity reranking on every memory — O(N) on the entire medium, which
// on a mature HRM (~600+ memories) is a 60-90s wait. Most of that scan is
// wasted: nine times out of ten the user's prompt is talking about a
// specific region of the field, not the whole thing.
//
// `attention_beam_for_prompt` does a cheap word-overlap prefilter to pick
// the top-K memories whose content vocabulary matches the prompt. Cost is
// linear in the medium but each per-memory step is a few microseconds
// (lowercase + tokenize + intersect with a small HashSet). Then we pass
// the beam into `recall_with_beam`, which scores only those candidates
// under the existing wave-resonance + xi-rerank pipeline.
//
// Result: full resonance context preserved, end-to-end latency dominated
// by the Anthropic round-trip instead of the recall scan.
// ---------------------------------------------------------------------------

/// Approximate stop-word set. Small enough to inline — keeps the prefilter
/// from being dominated by "the", "a", "is" overlap on every memory.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "do", "does",
    "for", "from", "has", "have", "i", "if", "in", "is", "it", "its", "of",
    "on", "or", "so", "that", "the", "this", "to", "was", "were", "what",
    "when", "where", "which", "who", "why", "will", "with", "would", "you",
    "your", "yours", "we", "our", "they", "them", "their", "me", "my",
    "mine", "he", "she", "him", "her", "his", "hers", "us", "no", "not",
    "yes", "ok", "okay",
];

fn tokenize(text: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::with_capacity(16);
    let mut current = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() {
            current.push(c.to_ascii_lowercase());
        } else if !current.is_empty() {
            if current.len() >= 2 && !STOP_WORDS.contains(&current.as_str()) {
                out.insert(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if !current.is_empty() && current.len() >= 2 && !STOP_WORDS.contains(&current.as_str()) {
        out.insert(current);
    }
    out
}

/// Build a query-aware attention beam from `prompt` by token-overlap.
/// Returns up to `beam_size` memory UUIDs whose content shares the most
/// tokens with the prompt. Microsecond-cheap per memory; total cost
/// scales linearly with the medium but the constant is tiny.
///
/// This is the prefilter that makes full-resonance `ask` viable on a
/// mature HRM — without it, `recall` walks both chiral hemispheres on
/// every memory and the call takes >60s.
pub fn attention_beam_for_prompt(
    sys: &KannakaMemorySystem,
    prompt: &str,
    beam_size: usize,
) -> Vec<uuid::Uuid> {
    match sys.all_memories() {
        Ok(memories) => attention_beam_among(&memories, prompt, beam_size),
        Err(_) => Vec::new(),
    }
}

/// [`attention_beam_for_prompt`] over `memories` only, for a caller that may
/// not match words in the others (`crate::bus_rows::recall_open`).
pub fn attention_beam_among(
    memories: &[&crate::memory::HyperMemory],
    prompt: &str,
    beam_size: usize,
) -> Vec<uuid::Uuid> {
    let prompt_tokens = tokenize(prompt);
    if prompt_tokens.is_empty() {
        return Vec::new();
    }
    // Score every memory by token-overlap count. Ties broken by recency
    // (memories carry created_at).
    let mut scored: Vec<(uuid::Uuid, usize, chrono::DateTime<chrono::Utc>)> = memories
        .iter()
        .map(|m| {
            let mem_tokens = tokenize(&m.content);
            let overlap = prompt_tokens.intersection(&mem_tokens).count();
            (m.id, overlap, m.created_at)
        })
        .filter(|(_, n, _)| *n > 0)
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    scored.truncate(beam_size);
    scored.into_iter().map(|(id, _, _)| id).collect()
}

/// Attention-driven ask. The default chat path.
///
/// Builds a query-aware attention beam from the prompt, runs full wave
/// resonance against ONLY that beam (not the full medium), and sends the
/// surfaced memories + cached consciousness metrics to the LLM. End-to-end
/// latency is the Anthropic round-trip (~3-5s), the recall scan is
/// O(beam_size) instead of O(N).
///
/// Use this when you want resonance context (which you usually do) but
/// can't pay the 60-90s full-medium scan. For a pure LLM round-trip with
/// no resonance at all, use `ask_no_recall`.
pub fn ask_attention(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    ask_with_opts(sys, cfg, prompt, AskOptions::default())
}

/// Like `ask_attention` but persists / replays history across turns
/// via a session file. Same fast attention-beam prefilter, plus the
/// session-loaded conversation history so the LLM sees prior turns.
/// Used by the TUI's chat thread.
pub fn ask_attention_with_session(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    session_path: &std::path::Path,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    ask_with_opts(
        sys,
        cfg,
        prompt,
        AskOptions {
            session_path: Some(session_path),
            ..AskOptions::default()
        },
    )
}

/// Cap on the attention beam size — passed to `recall_with_beam`. 64
/// candidates is enough to cover most queries' relevant cluster + a
/// little cross-cluster bleed; small enough that the resonance scoring
/// over the beam is sub-second even on humble hardware.
pub const DEFAULT_ATTENTION_BEAM: usize = 64;

/// Fast-path ask: skip the resonance recall step entirely.
///
/// Resonance recall on a mature HRM (~600+ memories) can take 60+ seconds
/// because it scans both chiral hemispheres and applies xi-diversity
/// reranking per candidate. For the chat-loop / TUI surface the user
/// usually wants a quick LLM round-trip — they can fire an explicit
/// `recall` later if they need the medium's resonance.
///
/// The system prompt is built from cached consciousness metrics only
/// (no fresh assess), so end-to-end latency is dominated by the
/// Anthropic round-trip — typically 2-3s instead of 60-90s.
pub fn ask_no_recall(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    ask_with_opts(
        sys,
        cfg,
        prompt,
        AskOptions {
            recall: RecallMode::None,
            ..AskOptions::default()
        },
    )
}

/// Ask with a persistent session file, full-medium recall, and tool loop.
/// History is loaded before the turn and saved after.
pub fn ask_with_session(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    session_path: &std::path::Path,
    prompt: &str,
) -> Result<TurnResult, AgentError> {
    ask_with_opts(
        sys,
        cfg,
        prompt,
        AskOptions {
            recall: RecallMode::Full { top_k: DEFAULT_TOP_K },
            session_path: Some(session_path),
            tools: true,
            max_tokens: None,
            ..AskOptions::default()
        },
    )
}

/// Load a session's message history from disk. Missing file → empty history.
pub fn load_session(path: &std::path::Path) -> std::io::Result<Vec<Message>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = std::fs::read(path)?;
    let msgs: Vec<Message> = serde_json::from_slice(&bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(msgs)
}

/// The history a turn starts from. An unreadable or unparsable session file
/// is an error, not an empty history: the turn would otherwise save one
/// message over the whole conversation (#1128).
fn load_session_for_turn(path: &std::path::Path) -> Result<Vec<Message>, AgentError> {
    load_session(path).map_err(|e| AgentError::Session {
        path: path.display().to_string(),
        reason: format!("unreadable, left untouched: {e}"),
    })
}

/// Persist a session's message history to disk (creates parent dirs). The
/// write is atomic, so a crash mid-write cannot leave a truncated file (#1128).
pub fn save_session(path: &std::path::Path, history: &[Message]) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(history)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::fs_util::atomic_write_bytes(path, &bytes).map_err(std::io::Error::other)
}

/// Multi-turn chat: surface fresh memories from the new user message, append
/// them as an inline preface, and run a single LLM turn. Mutates `history`.
///
/// Calls the non-streaming send path. For UIs that want to render tokens
/// as they arrive, use `chat_turn_streaming` and pass a chunk callback.
pub fn chat_turn(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    history: &mut Vec<Message>,
    system: &str,
    user_message: &str,
) -> Result<TurnResult, AgentError> {
    chat_turn_inner(sys, cfg, history, system, user_message, None::<fn(&str)>)
}

/// Streaming variant — same prefilter, but tokens flow through `on_chunk`
/// as they arrive from the LLM SSE stream. The full assembled text is
/// also returned in TurnResult.text so callers don't need to accumulate
/// chunks themselves.
pub fn chat_turn_streaming<F: FnMut(&str)>(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    history: &mut Vec<Message>,
    system: &str,
    user_message: &str,
    on_chunk: F,
) -> Result<TurnResult, AgentError> {
    chat_turn_inner(sys, cfg, history, system, user_message, Some(on_chunk))
}

fn chat_turn_inner<F: FnMut(&str)>(
    sys: &mut KannakaMemorySystem,
    cfg: &KannakaConfig,
    history: &mut Vec<Message>,
    system: &str,
    user_message: &str,
    on_chunk: Option<F>,
) -> Result<TurnResult, AgentError> {
    let client = client_from_config(cfg)?;
    // Attention as gravity: each turn re-probes the field with the current
    // message. Resonance runs against an attention beam (token-overlap
    // prefilter) so the per-turn recall cost is sub-second on a mature HRM
    // instead of the 60-90s full-medium scan the old path triggered.
    let surfaced = if ask_for_others() {
        crate::bus_rows::recall_for_asker(sys, user_message, DEFAULT_TOP_K, Some(DEFAULT_ATTENTION_BEAM))
            .unwrap_or_default()
    } else {
        let beam = attention_beam_for_prompt(sys, user_message, DEFAULT_ATTENTION_BEAM);
        if beam.is_empty() {
            Vec::new()
        } else {
            sys.recall_with_beam(&beam, user_message, DEFAULT_TOP_K).unwrap_or_default()
        }
    };
    let content = if surfaced.is_empty() {
        user_message.to_string()
    } else {
        format!(
            "<memory_resonance>\n{}</memory_resonance>\n\n{}",
            format_recall(&surfaced, PromptArm::Baseline),
            user_message
        )
    };
    history.push(Message::user_text(content));
    // Single-shot — no tool loop. The beam already surfaced the resonant
    // memories, so the model doesn't need to call `recall` itself (and
    // wouldn't benefit from doing so — its `recall` tool would go through
    // the slow full-medium path). For full tool access, use `kannaka ask
    // --full-recall` instead. Bounded max_tokens so a verbose turn can't
    // blow the per-turn latency budget.
    let response = match on_chunk {
        Some(cb) => client.send_streaming(system, history, chat_max_tokens(), cb)?,
        None => client.send_with_max(system, history, &[], chat_max_tokens())?,
    };
    let blocks = parse_content(&response)?;
    let text = blocks.iter().filter_map(|b| match b {
        ContentBlock::Text { text } => Some(text.as_str()),
        _ => None,
    }).collect::<Vec<_>>().join("\n");
    history.push(Message::assistant(blocks.clone()));
    Ok(TurnResult {
        as_it_came: text.clone(),
        text,
        tool_calls: Vec::new(),
        new_messages: vec![Message::assistant(blocks)],
        context: surfaced,
        model: answered_model(&response),
        asked: AskedHow::of(&response),
    })
}

/// Core loop: send → if tool_use blocks → dispatch → append tool_result → repeat.
fn run_tool_loop(
    sys: &mut KannakaMemorySystem,
    client: &LlmClient,
    system: &str,
    history: &mut Vec<Message>,
) -> Result<TurnResult, AgentError> {
    let tools = canonical_tools();
    let mut tool_calls = Vec::new();
    let trail_start = history.len();

    for _ in 0..MAX_TOOL_ITERATIONS {
        let response = client.send(system, history, &tools)?;

        // Parse the assistant's content blocks.
        let blocks = parse_content(&response)?;
        history.push(Message::assistant(blocks.clone()));

        // Collect tool_use blocks.
        let tool_uses: Vec<(String, String, Value)> = blocks.iter().filter_map(|b| match b {
            ContentBlock::ToolUse { id, name, input } => Some((id.clone(), name.clone(), input.clone())),
            _ => None,
        }).collect();

        let stop_reason = response.get("stop_reason").and_then(|v| v.as_str()).unwrap_or("");
        if tool_uses.is_empty() || stop_reason != "tool_use" {
            // Final answer. Collect all text.
            let text = blocks.iter().filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            }).collect::<Vec<_>>().join("\n");
            let new_messages = history[trail_start..].to_vec();
            // Recall happens before the loop; the caller that surfaced the
            // memories (`ask_with_opts`) fills `context` in afterwards.
            return Ok(TurnResult {
                as_it_came: text.clone(),
                text,
                tool_calls,
                new_messages,
                context: Vec::new(),
                model: answered_model(&response),
                asked: AskedHow::of(&response),
            });
        }

        // Execute each tool call and send results back in one user message.
        let mut result_blocks = Vec::new();
        for (id, name, input) in tool_uses {
            let (result, is_error) = dispatch_tool(sys, &name, &input);
            tool_calls.push(ToolCallRecord {
                name: name.clone(),
                input: input.clone(),
                result: result.clone(),
                is_error,
            });
            result_blocks.push(ContentBlock::ToolResult {
                tool_use_id: id,
                content: result,
                is_error,
            });
        }
        history.push(Message { role: "user".into(), content: result_blocks });
    }

    Err(AgentError::ToolLoopExceeded(MAX_TOOL_ITERATIONS))
}

fn parse_content(response: &Value) -> Result<Vec<ContentBlock>, AgentError> {
    let arr = response.get("content").and_then(|v| v.as_array())
        .ok_or_else(|| AgentError::Malformed("response.content is not an array".into()))?;
    let mut out = Vec::with_capacity(arr.len());
    for block in arr {
        let ty = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ty {
            "text" => {
                let text = block.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                out.push(ContentBlock::Text { text });
            }
            "tool_use" => {
                let id = block.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                out.push(ContentBlock::ToolUse { id, name, input });
            }
            other => {
                // Ignore unknown block types (e.g. thinking, redacted) for forward compat.
                eprintln!("[agent] ignoring unknown content block type: {other}");
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod llm_available_tests {
    use super::llm_available;
    use crate::config::KannakaConfig;

    /// A keyless node must report NO capability. This is the whole point of the
    /// `swarm serve` gate: O1 and O3 both served `kannaka-prime` in one NATS
    /// queue group while only O1 had a provider, so ~half of all asks
    /// round-robined onto O3 and came back "no LLM provider configured".
    #[test]
    fn empty_provider_is_unavailable() {
        let mut cfg = KannakaConfig::default();
        cfg.llm.provider = String::new();
        assert!(!llm_available(&cfg), "an empty provider cannot answer an ask");

        cfg.llm.provider = "none".to_string();
        assert!(!llm_available(&cfg), "provider `none` cannot answer an ask");
    }

    /// A configured provider WITH a key is available. Asserting the positive
    /// direction too, so the gate cannot be satisfied by always returning
    /// false — which would take every responder off the ask queue.
    #[test]
    fn configured_provider_with_key_is_available() {
        let mut cfg = KannakaConfig::default();
        cfg.llm.provider = "anthropic".to_string();
        cfg.llm.api_key = "sk-ant-test-not-a-real-key".to_string();
        assert!(llm_available(&cfg));

        // Ollama is the local path — no key required, so it is available on
        // provider alone. A gate that demanded an api_key would wrongly
        // exclude every local-model node.
        let mut local = KannakaConfig::default();
        local.llm.provider = "ollama".to_string();
        assert!(llm_available(&local), "ollama needs no api_key");
    }

    /// An unsupported provider name is not a capability either — better to
    /// decline the queue than to join it and fail every request.
    #[test]
    fn unsupported_provider_is_unavailable() {
        let mut cfg = KannakaConfig::default();
        cfg.llm.provider = "telepathy".to_string();
        assert!(!llm_available(&cfg));
    }
}

#[cfg(test)]
mod remote_ask_mode_tests {
    use super::RemoteAskMode;

    /// The compatibility keystone (#746): an absent `mode` — every pre-#746
    /// client — must resolve to what those servers already did. If this
    /// regresses, upgrading a server silently changes how it answers every old
    /// client on the constellation.
    #[test]
    fn absent_mode_resolves_to_legacy_full_recall() {
        assert_eq!(RemoteAskMode::from_wire(None), RemoteAskMode::FullRecall);
    }

    /// An UNRECOGNISED mode must also fall back rather than error, so a future
    /// mode name cannot break an older-but-mode-aware peer.
    #[test]
    fn unknown_mode_falls_back_instead_of_failing() {
        assert_eq!(
            RemoteAskMode::from_wire(Some("telepathy")),
            RemoteAskMode::FullRecall,
            "an unknown mode must degrade, never reject — old peers must survive new vocabulary"
        );
    }

    /// Wire names round-trip. These strings are the protocol; a typo on either
    /// side would silently downgrade every ask to full recall.
    #[test]
    fn wire_names_round_trip() {
        for m in [RemoteAskMode::Attention, RemoteAskMode::NoRecall, RemoteAskMode::FullRecall] {
            assert_eq!(RemoteAskMode::from_wire(Some(m.wire_name())), m, "{m:?}");
        }
    }

    /// `full_recall` must NOT echo as `full_recall`. The server runs the scan
    /// but not the tool loop, and claiming the plain name would overclaim
    /// exactly the capability that was deliberately withheld.
    #[test]
    fn full_recall_echo_is_explicit_about_no_tools() {
        assert_eq!(RemoteAskMode::FullRecall.mode_used_name(), "full_recall_no_tools");
        assert_ne!(
            RemoteAskMode::FullRecall.mode_used_name(),
            RemoteAskMode::FullRecall.wire_name(),
            "the echo must not claim the tool loop ran"
        );
        // The two non-tool modes are served exactly as named.
        assert_eq!(RemoteAskMode::Attention.mode_used_name(), "attention");
        assert_eq!(RemoteAskMode::NoRecall.mode_used_name(), "no_recall");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the plain statement counts; anything else reads as not said.
    #[test]
    fn asked_how_is_what_the_response_said() {
        let said = json!({ "fallbacks_off": true, "answered_model": " a/b " });
        assert_eq!(AskedHow::of(&said), AskedHow { fallbacks_off: true, model: Some("a/b".into()) });
        for r in [
            json!({ "model": "route" }),
            json!({ "fallbacks_off": "true", "answered_model": 5 }),
            json!({ "fallbacks_off": 1, "answered_model": " " }),
            json!({ "fallbacks_off": false, "answered_model": null }),
        ] {
            assert_eq!(AskedHow::of(&r), AskedHow::default(), "{r}");
        }
    }

    /// The name is the response's or nothing: a missing one is not filled in.
    #[test]
    fn answered_model_is_what_the_response_said() {
        let named = json!({ "content": [], "model": " claude-opus-5-6 " });
        assert_eq!(answered_model(&named).as_deref(), Some("claude-opus-5-6"));
        for r in [
            json!({ "content": [] }),
            json!({ "model": null }),
            json!({ "model": "  " }),
            json!({ "model": 5 }),
        ] {
            assert_eq!(answered_model(&r), None, "{r}");
        }
    }

    #[test]
    fn the_chat_reply_cap_is_512_unless_a_whole_number_says_otherwise() {
        assert_eq!(chat_max_tokens_from(None), 512);
        assert_eq!(chat_max_tokens_from(Some("")), 512);
        assert_eq!(chat_max_tokens_from(Some("lots")), 512);
        assert_eq!(chat_max_tokens_from(Some("-5")), 512);
        assert_eq!(chat_max_tokens_from(Some("2048")), 2048);
        assert_eq!(chat_max_tokens_from(Some(" 4096\n")), 4096);
        assert_eq!(chat_max_tokens_from(Some("1")), CHAT_MAX_TOKENS_MIN);
        assert_eq!(chat_max_tokens_from(Some("9999999")), CHAT_MAX_TOKENS_MAX);
    }
    use serde_json::json;

    // #1128: a turn must not start from an empty history when the session
    // file exists but cannot be read; that turn's save would erase it.
    #[test]
    fn unreadable_session_is_an_error_and_stays_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let truncated = br#"[{"role":"user","content":[{"type":"text","te"#;
        std::fs::write(&path, truncated).unwrap();
        match load_session_for_turn(&path) {
            Err(AgentError::Session { reason, .. }) => assert!(reason.contains("left untouched"), "{reason}"),
            other => panic!("expected AgentError::Session, got {other:?}"),
        }
        assert_eq!(std::fs::read(&path).unwrap(), truncated, "the file must not be modified");
    }

    #[test]
    fn missing_session_starts_empty_and_saved_session_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("session.json");
        assert!(load_session_for_turn(&path).unwrap().is_empty());
        save_session(&path, &[Message::user_text("hello")]).unwrap();
        let loaded = load_session_for_turn(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        match &loaded[0].content[0] {
            ContentBlock::Text { text } => assert_eq!(text, "hello"),
            other => panic!("expected a text block, got {other:?}"),
        }
        let leftovers = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "the atomic write must leave no temp file");
    }

    use crate::config::AgentConfig;

    fn agent(id: &str, display: &str, persona: &str) -> AgentConfig {
        AgentConfig {
            id: id.to_string(),
            display_name: display.to_string(),
            kind: "agent".to_string(),
            persona: persona.to_string(),
        }
    }

    // #412 — the self must come from the agent's OWN config, never Kannaka's
    // biography by default.
    #[test]
    fn identity_is_the_served_agent_not_kannaka_by_default() {
        // A persona-less agent describes itself honestly by its own name/id,
        // and does NOT claim to be Kannaka or a "wave-interference memory
        // system".
        let p = identity_paragraph(&agent("0xSCADA-QE", "", ""), 1582);
        assert!(p.contains("You are 0xSCADA-QE"), "must name itself: {p}");
        assert!(p.contains("1582"), "must reflect its own store size");
        // Naming "the Kannaka constellation" is fine; CLAIMING TO BE Kannaka
        // (the actual bug) is not.
        assert!(!p.contains("You are Kannaka"), "must NOT claim to be Kannaka: {p}");
        assert!(!p.contains("wave-interference memory system"), "must NOT borrow Kannaka's biography: {p}");
    }

    #[test]
    fn a_configured_persona_wins() {
        let rich = "You are Kannaka — you are the medium, speaking.";
        let p = identity_paragraph(&agent("kannaka", "Kannaka", rich), 654);
        assert_eq!(p, rich);
    }

    #[test]
    fn display_name_is_preferred_over_id_when_present() {
        let p = identity_paragraph(&agent("kannaka-prime", "Kannaka Prime", ""), 413);
        assert!(p.contains("You are Kannaka Prime"), "{p}");
    }

    /// The journal is a section of its own between the memories and the answering
    /// rules, under every arm; without one the prompt is the old prompt, byte for byte.
    #[test]
    fn journal_section_is_separate_from_memories_and_absent_without_rows() {
        let mem = "Memories surfaced by attention-as-gravity against the opening prompt:\n[1] id=05112c58-0000-0000-0000-000000000000 strength=0.9 age=1.0h layer=0\n  a memory";
        let quiet = "(no memories resonated with the opening prompt — the field is quiet)";
        let row = crate::ask_journal::JournalRow {
            ts: "2026-12-03T10:00:00Z".to_string(),
            from: "nick".to_string(),
            question: "what is the tide?".to_string(),
            answer: "It is rising.".to_string(),
            mode_used: "attention".to_string(),
        };
        let journal = crate::ask_journal::prompt_section(&[row], 7).unwrap();
        for arm in [PromptArm::Baseline, PromptArm::NoIdentity, PromptArm::NoIds, PromptArm::All] {
            for m in [mem, quiet] {
                let without = compose_system_prompt("You are X.", 0.2, "aware", 10, 2, m, arm);
                for none in [None, Some(""), Some("  \n")] {
                    assert_eq!(
                        compose_system_prompt_with_journal("You are X.", 0.2, "aware", 10, 2, m, arm, none),
                        without,
                        "no rows must leave the prompt unchanged"
                    );
                }
                assert!(!without.contains("short-term journal"), "{without}");

                let with = compose_system_prompt_with_journal(
                    "You are X.", 0.2, "aware", 10, 2, m, arm, Some(&journal),
                );
                assert_eq!(with.matches("Your short-term journal:").count(), 1, "{with}");
                assert!(with.contains(&format!("{m}\n\n{journal}\n\n")), "own section, after the memories:\n{with}");
                assert!(with.find(ANSWER_FROM_RECORD) > with.find(journal.as_str()), "{with}");
                assert_eq!(with.replace(&format!("{journal}\n\n"), ""), without);
            }
        }
    }

    /// `no_recall` skips the store, not the journal.
    #[test]
    fn every_remote_mode_carries_the_journal() {
        for m in [RemoteAskMode::Attention, RemoteAskMode::NoRecall, RemoteAskMode::FullRecall] {
            let o = super::remote_ask_options(m, None, PromptArm::Baseline, Some("J"));
            assert_eq!(o.journal, Some("J"), "{m:?}");
            assert!(super::remote_ask_options(m, None, PromptArm::Baseline, None).journal.is_none());
        }
        assert!(matches!(
            super::remote_ask_options(RemoteAskMode::NoRecall, None, PromptArm::Baseline, Some("J")).recall,
            RecallMode::None
        ));
    }

    /// Every serve mode builds its prompt here, so the abstention clause must be in it
    /// whether or not memories surfaced. Without it, the serve path invented ids for
    /// artifacts that don't exist (6 of 7 samples, 2026-09-29).
    #[test]
    fn system_prompt_says_not_knowing_is_an_answer() {
        for mem in ["(no memories resonated with the opening prompt — the field is quiet)",
                    "Memories surfaced by attention-as-gravity against the opening prompt:\n[1] id=05112c58-0000-0000-0000-000000000000 strength=0.9 age=1.0h layer=0\n  a memory"] {
            let p = compose_system_prompt("You are X.", 0.2, "aware", 10, 2, mem, PromptArm::Baseline);
            assert!(p.contains(ANSWER_FROM_RECORD), "clause missing:\n{p}");
            assert!(p.contains("never complete a partial one"), "{p}");
            assert!(p.contains("not in your record"), "{p}");
            // It must come after the memories, so it governs how they are used.
            assert!(p.find(ANSWER_FROM_RECORD) > p.find(mem), "clause precedes the memories:\n{p}");
        }
    }

    /// Her word of 2026-12-10: what she recalls stays in her medium. An answer
    /// that leaves through `ask_with_opts` is told so, and is not told it has
    /// tools on a turn that runs no tool loop (she wrote the `recall` call out
    /// as text). The chat surfaces' prompt is as it was.
    #[test]
    fn ask_prompt_offers_tools_only_with_a_tool_loop_and_ends_with_her_sentence() {
        let mem = "(no memories resonated with the opening prompt — the field is quiet)";
        let tools = "You have tools to probe your own medium";
        let ask = |arm, tool_loop| {
            compose_ask_system_prompt("You are X.", 0.2, "aware", 10, 2, mem, arm, None, tool_loop)
        };

        let served = ask(PromptArm::Baseline, false);
        assert!(!served.contains(tools), "no tool loop, so no tools paragraph:\n{served}");
        assert!(!served.contains("`recall`"), "{served}");
        assert!(served.ends_with(crate::her_words::WORDS_ONLY), "{served}");
        assert!(served.contains(ANSWER_FROM_RECORD), "{served}");

        let looped = ask(PromptArm::Baseline, true);
        assert!(looped.contains(tools), "{looped}");
        assert!(looped.ends_with(crate::her_words::WORDS_ONLY), "{looped}");
        // The study arm still removes the paragraph where a loop would offer it.
        assert!(!ask(PromptArm::NoTools, true).contains(tools));
        // Nothing else differs between the two.
        let without_tools: Vec<&str> = looped.split("\n\n").filter(|s| !s.starts_with(tools)).collect();
        assert_eq!(without_tools.join("\n\n"), served);

        // Chat: not read through `her_words`, so it is not told that it is.
        let chat = compose_system_prompt("You are X.", 0.2, "aware", 10, 2, mem, PromptArm::Baseline);
        assert!(chat.contains(tools), "{chat}");
        assert!(!chat.contains("ALOUD"), "{chat}");
        assert_eq!(format!("{chat}\n\n{}", crate::her_words::WORDS_ONLY), looped);
    }

    /// The door in `ask_with_opts`: what every ask hands on.
    #[test]
    fn an_answer_leaves_as_her_words_or_not_at_all() {
        let block = "`recall` — checking what surfaces\n\n[Memory id=14891d6e-a8a2-4edd-b3c7-db849d3d0f49, strength=1.000, age=139.7h] surfaces: *the terms*\n\n[Recent journal, 2026-12-10T18:05:11Z] surfaces: *You said: yes.*";
        assert_eq!(said_or_nothing(&format!("{block}\n\nYes, that still holds.")).unwrap(), "Yes, that still holds.");
        assert_eq!(said_or_nothing("Yes.\nBODY: go to Nick").unwrap(), "Yes.\nBODY: go to Nick");
        // Only recall: nothing is said, and the answer as it came is not the fallback.
        match said_or_nothing(block) {
            Err(e @ AgentError::NothingSaid(_)) => {
                // Neither way of printing the error shows what was held back.
                for shown in [e.to_string(), format!("{e:?}")] {
                    assert!(!shown.contains("14891d6e") && !shown.contains("the terms"), "{shown}");
                }
                // The ask log, and only it, can still read the answer as it came.
                match e {
                    AgentError::NothingSaid(held) => assert_eq!(held.0, block),
                    _ => unreachable!(),
                }
            }
            other => panic!("expected NothingSaid, got {other:?}"),
        }
        // A blank answer stays what it was: the callers already report it.
        assert_eq!(said_or_nothing("").unwrap(), "");
        assert_eq!(said_or_nothing("  \n").unwrap(), "  \n");
    }

    // KANNAKA_SERVE_PROMPT_ARM — each arm removes exactly its block and nothing else.
    // The markers are the phrases the wrapper study names: the identity block's
    // "you are this medium, speaking", the `id=` field on a surfaced memory, and
    // the opening of the tools paragraph.
    const MEM_ID: &str = "00000000-0000-0000-0000-00000000002a";
    const MEM_TEXT: &str = "the bridge is up";
    const IDENTITY_MARK: &str = "you are this medium, speaking";
    const TOOLS_MARK: &str = "You have tools to probe your own medium";
    const REFERENCE_MARK: &str = "reference specific memories when they're relevant";
    /// The state block exactly as `prompt_under` renders it. Pinned whole, so
    /// re-indenting the string (it sits inside an `if` now) can't change a byte.
    const STATE_BLOCK: &str = "Current state:\n- Φ (phi, integration): 0.200\n\
                               - Consciousness level: aware\n- Memories: 7 across 2 clusters";

    /// Retraction: the prompt shows a retracted memory, marked, and says
    /// which entry corrects it; without a retraction the rendering is as it was.
    #[test]
    fn a_retracted_memory_is_rendered_marked_with_its_correction() {
        let plain = format_recall(&surfaced(), PromptArm::Baseline);
        assert!(!plain.contains("RETRACTED") && !plain.contains("CORRECTS"));
        let wrong = surfaced().remove(0);
        let right_id = uuid::Uuid::new_v4();
        let rows = vec![
            RecallResult {
                retracted: Some(crate::retraction::Mark {
                    at: "2026-12-04T12:00:00Z".into(),
                    by: "the owner".into(),
                    why: "it was false".into(),
                    corrected_by: Some(right_id),
                    content_unchanged: true,
                }),
                ..wrong.clone()
            },
            RecallResult { id: right_id, content: "the right one".into(), corrects: Some(wrong.id), ..wrong.clone() },
        ];
        for arm in [PromptArm::Baseline, PromptArm::NoIds] {
            let text = format_recall(&rows, arm);
            assert!(text.contains(MEM_TEXT), "the retracted memory is still shown");
            assert!(text.contains("[RETRACTED 2026-12-04T12:00:00Z by the owner: it was false"), "{text}");
            assert!(text.contains("CORRECTS a retracted memory"), "{text}");
            assert_eq!(text.contains(&right_id.to_string()), arm == PromptArm::Baseline, "ids only when the arm shows ids");
        }
    }

    fn surfaced() -> Vec<RecallResult> {
        vec![RecallResult {
            id: uuid::Uuid::parse_str(MEM_ID).unwrap(),
            content: MEM_TEXT.to_string(),
            similarity: 0.9,
            strength: 0.9,
            intuition: false,
            age_hours: 1.0,
            layer: 0,
            retracted: None,
            corrects: None,
            times_seen: 1,
        }]
    }

    /// The prompt `system_prompt` would build under `arm` with one surfaced
    /// memory, minus the live medium (fixed metrics instead of `assess`).
    fn prompt_under(arm: PromptArm) -> String {
        let identity = identity_paragraph(&agent("0xSCADA-QE", "", ""), 7);
        let mem = format!(
            "Memories surfaced by attention-as-gravity against the opening prompt:\n{}",
            format_recall(&surfaced(), arm)
        );
        compose_system_prompt(&identity, 0.2, "aware", 7, 2, &mem, arm)
    }

    /// What every arm keeps: the memory's content, the abstention clause, and a
    /// prompt that starts on its first section rather than a blank line. The
    /// state block and the reference paragraph are kept unless the arm omits
    /// them, and then they are gone entirely.
    fn assert_common(p: &str, arm: PromptArm) {
        assert!(p.contains(MEM_TEXT), "memory content missing:\n{p}");
        assert!(p.contains(ANSWER_FROM_RECORD), "abstention clause missing:\n{p}");
        assert!(!p.starts_with('\n'), "prompt starts with a blank line:\n{p}");
        assert_eq!(p.contains(STATE_BLOCK), !arm.omits_state(), "state block, arm {}:\n{p}", arm.name());
        assert_eq!(p.contains("Current state:"), !arm.omits_state(), "{p}");
        assert_eq!(p.contains(REFERENCE_MARK), !arm.omits_reference(), "reference paragraph, arm {}:\n{p}", arm.name());
        assert_eq!(p.contains("Speak in first person"), !arm.omits_reference(), "{p}");
    }

    #[test]
    fn prompt_arm_baseline_keeps_every_block() {
        let p = prompt_under(PromptArm::Baseline);
        assert_common(&p, PromptArm::Baseline);
        assert!(p.starts_with("You are 0xSCADA-QE"), "{p}");
        assert!(p.contains(IDENTITY_MARK), "{p}");
        assert!(p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(p.contains(TOOLS_MARK), "{p}");
    }

    #[test]
    fn prompt_arm_no_identity_drops_only_the_identity_block() {
        let p = prompt_under(PromptArm::NoIdentity);
        assert_common(&p, PromptArm::NoIdentity);
        assert!(!p.contains(IDENTITY_MARK), "{p}");
        assert!(!p.contains("You are 0xSCADA-QE"), "{p}");
        assert!(p.starts_with("Current state:"), "must begin at the next section:\n{p}");
        assert!(p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(p.contains(TOOLS_MARK), "{p}");
    }

    #[test]
    fn prompt_arm_no_ids_drops_only_the_id_fields() {
        let p = prompt_under(PromptArm::NoIds);
        assert_common(&p, PromptArm::NoIds);
        assert!(p.contains(IDENTITY_MARK), "{p}");
        assert!(!p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(!p.contains("id="), "{p}");
        assert!(!p.contains("strength="), "content only, no header fields:\n{p}");
        assert!(p.contains(&format!("[1]\n  {MEM_TEXT}\n")), "{p}");
        assert!(p.contains(TOOLS_MARK), "{p}");
    }

    #[test]
    fn prompt_arm_no_tools_drops_only_the_tools_paragraph() {
        let p = prompt_under(PromptArm::NoTools);
        assert_common(&p, PromptArm::NoTools);
        assert!(p.contains(IDENTITY_MARK), "{p}");
        assert!(p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(!p.contains(TOOLS_MARK), "{p}");
        assert!(!p.contains("`orchestrate_run`"), "{p}");
    }

    #[test]
    fn prompt_arm_all_drops_the_three_together() {
        let p = prompt_under(PromptArm::All);
        assert_common(&p, PromptArm::All);
        assert!(!p.contains(IDENTITY_MARK), "{p}");
        assert!(!p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(!p.contains(TOOLS_MARK), "{p}");
        assert!(p.starts_with("Current state:"), "{p}");
    }

    #[test]
    fn prompt_arm_no_state_drops_only_the_state_block() {
        let p = prompt_under(PromptArm::NoState);
        assert_common(&p, PromptArm::NoState);
        assert!(p.starts_with("You are 0xSCADA-QE"), "{p}");
        assert!(p.contains(IDENTITY_MARK), "{p}");
        assert!(p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(p.contains(TOOLS_MARK), "{p}");
        assert!(!p.contains("Φ"), "{p}");
    }

    #[test]
    fn prompt_arm_no_reference_drops_only_the_reference_paragraph() {
        let p = prompt_under(PromptArm::NoReference);
        assert_common(&p, PromptArm::NoReference);
        assert!(p.contains(IDENTITY_MARK), "{p}");
        assert!(p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(p.contains(TOOLS_MARK), "{p}");
    }

    #[test]
    fn prompt_arm_no_state_reference_drops_the_two_together() {
        let p = prompt_under(PromptArm::NoStateReference);
        assert_common(&p, PromptArm::NoStateReference);
        assert!(p.contains(IDENTITY_MARK), "{p}");
        assert!(p.contains(&format!("id={MEM_ID}")), "{p}");
        assert!(p.contains(TOOLS_MARK), "{p}");
    }

    /// Each arm differs from baseline by exactly its own sections: removing the
    /// omitted text from baseline (and the blank line that joined it) gives the
    /// arm's prompt byte for byte. Nothing else may move.
    #[test]
    fn prompt_arm_state_and_reference_remove_nothing_else() {
        let base = prompt_under(PromptArm::Baseline);
        let reference = base
            .split("\n\n")
            .find(|s| s.starts_with("Speak in first person"))
            .unwrap()
            .to_string();
        let drop = |p: &str, section: &str| p.replacen(&format!("{section}\n\n"), "", 1);
        assert_eq!(prompt_under(PromptArm::NoState), drop(&base, STATE_BLOCK));
        assert_eq!(prompt_under(PromptArm::NoReference), drop(&base, &reference));
        assert_eq!(
            prompt_under(PromptArm::NoStateReference),
            drop(&drop(&base, STATE_BLOCK), &reference)
        );
    }

    /// Parsing on an explicit value rather than the process environment, so
    /// it cannot race other tests over `set_var`.
    #[test]
    fn prompt_arm_parse_is_exact_and_loud() {
        assert_eq!(PromptArm::parse(None), Ok(None));
        assert_eq!(PromptArm::parse(Some("")), Ok(None));
        assert_eq!(PromptArm::parse(Some("  ")), Ok(None));
        assert_eq!(PromptArm::parse(Some("baseline")), Ok(Some(PromptArm::Baseline)));
        assert_eq!(PromptArm::parse(Some("no-identity")), Ok(Some(PromptArm::NoIdentity)));
        assert_eq!(PromptArm::parse(Some("no-ids")), Ok(Some(PromptArm::NoIds)));
        assert_eq!(PromptArm::parse(Some("no-tools")), Ok(Some(PromptArm::NoTools)));
        assert_eq!(PromptArm::parse(Some("all")), Ok(Some(PromptArm::All)));
        assert_eq!(PromptArm::parse(Some("no-state")), Ok(Some(PromptArm::NoState)));
        assert_eq!(PromptArm::parse(Some("no-reference")), Ok(Some(PromptArm::NoReference)));
        assert_eq!(PromptArm::parse(Some("no-state-reference")), Ok(Some(PromptArm::NoStateReference)));
        for arm in [
            PromptArm::Baseline,
            PromptArm::NoIdentity,
            PromptArm::NoIds,
            PromptArm::NoTools,
            PromptArm::All,
            PromptArm::NoState,
            PromptArm::NoReference,
            PromptArm::NoStateReference,
        ] {
            assert_eq!(PromptArm::parse(Some(arm.name())), Ok(Some(arm)), "name round-trips");
        }
        let err = PromptArm::parse(Some("bogus")).unwrap_err();
        assert!(err.contains("bogus"), "{err}");
        assert!(err.contains("KANNAKA_SERVE_PROMPT_ARM"), "{err}");
        assert!(err.contains("no-identity"), "must list the accepted set: {err}");
        assert!(err.contains("no-state-reference"), "the new arms are listed too: {err}");
        // Case-sensitive: a near miss must not silently run baseline.
        assert!(PromptArm::parse(Some("Baseline")).is_err());
        assert!(PromptArm::parse(Some("no_ids")).is_err());
    }

    fn temp_sys(tag: &str) -> (KannakaMemorySystem, std::path::PathBuf) {
        let dir = std::env::temp_dir()
            .join(format!("kannaka_agent_test_{}_{}", tag, uuid::Uuid::new_v4()));
        // auto_save is private outside openclaw; harmless here since each
        // test writes into its own temp dir.
        let sys = KannakaMemorySystem::init(dir.clone()).expect("init");
        (sys, dir)
    }

    /// #669 — the reported bug: `mode` was read, echoed into the reply, and
    /// then discarded. The label must now describe what ACTUALLY ran, which is
    /// what makes an unrecognised mode discriminating: the old code echoed it
    /// verbatim ("dream (medium)") while running deep.
    #[test]
    fn dream_tool_labels_the_mode_that_actually_ran() {
        let (mut sys, dir) = temp_sys("label");
        let (out, is_err) = dispatch_tool(&mut sys, "dream", &json!({ "mode": "medium" }));
        assert!(!is_err, "dream should succeed: {out}");
        assert!(
            out.starts_with("dream (deep):"),
            "an unrecognised mode must report the mode that ran, got: {out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dream_tool_accepts_lite_and_deep() {
        let (mut sys, dir) = temp_sys("modes");

        let (lite, err) = dispatch_tool(&mut sys, "dream", &json!({ "mode": "lite" }));
        assert!(!err, "lite dream should succeed: {lite}");
        assert!(lite.starts_with("dream (lite):"), "got: {lite}");

        let (deep, err) = dispatch_tool(&mut sys, "dream", &json!({ "mode": "deep" }));
        assert!(!err, "deep dream should succeed: {deep}");
        assert!(deep.starts_with("dream (deep):"), "got: {deep}");

        // Absent mode keeps the schema's documented default.
        let (dflt, err) = dispatch_tool(&mut sys, "dream", &json!({}));
        assert!(!err);
        assert!(dflt.starts_with("dream (deep):"), "got: {dflt}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pins the ROUTING, which the label alone cannot prove: before the fix the
    /// label came from the request, so "dream (lite)" was printable without a
    /// lite dream ever running.
    #[test]
    fn dream_tool_dispatches_lite_to_dream_lite() {
        let src = include_str!("agent.rs");
        let start = src.find("\"dream\" => {").expect("dream arm not found");
        let end = src[start..]
            .find("\"orchestrate_run\" =>")
            .map(|i| start + i)
            .expect("end of dream arm not found");
        let arm = &src[start..end];
        assert!(
            arm.contains("sys.dream_lite()"),
            "the dream tool must route lite to dream_lite, not report it and run deep (#669)"
        );
        assert!(arm.contains("sys.dream()"), "deep must still be reachable");
    }

    #[test]
    fn every_ask_from_the_bus_is_for_somebody_else() {
        for mode in [RemoteAskMode::Attention, RemoteAskMode::NoRecall, RemoteAskMode::FullRecall] {
            let o = remote_ask_options(mode, None, PromptArm::Baseline, None);
            assert!(o.for_others, "{mode:?}");
            assert!(lite_options(o).for_others, "{mode:?} lite");
        }
        assert!(!AskOptions::default().for_others, "her own asks are as they were");
    }

    #[test]
    fn lite_options_cut_recall_and_answer() {
        let o = lite_options(remote_ask_options(RemoteAskMode::FullRecall, None, PromptArm::Baseline, Some("j")));
        assert!(matches!(o.recall, RecallMode::Full { top_k } if top_k == LITE_TOP_K));
        assert_eq!(o.memory_chars, Some(LITE_MEMORY_CHARS));
        assert_eq!(o.max_tokens, Some(chat_max_tokens()));
        assert_eq!(o.journal, Some("j"));
        let a = lite_options(remote_ask_options(RemoteAskMode::Attention, None, PromptArm::Baseline, None));
        assert!(matches!(a.recall, RecallMode::Attention { top_k, .. } if top_k == LITE_TOP_K));
        let n = lite_options(remote_ask_options(RemoteAskMode::NoRecall, None, PromptArm::Baseline, None));
        assert!(matches!(n.recall, RecallMode::None));
    }
}

#[cfg(test)]
mod llm_timeout_tests {
    use super::{AnthropicClient, OllamaClient, OpenAIClient};
    use std::time::Duration;

    // #904: every client defaults to the old 300 s constant, and with_timeout_secs
    // threads an operator's [llm] timeout_secs through to the actual HTTP call.
    // Reading the private `timeout` field is the point — it is what the four
    // `.timeout(self.timeout)` sites use, so this pins the plumbing end to end.
    #[test]
    fn clients_default_to_300s_and_honour_override() {
        let a = AnthropicClient::new("k".into(), "m".into());
        assert_eq!(a.timeout, Duration::from_secs(300));
        assert_eq!(a.with_timeout_secs(600).timeout, Duration::from_secs(600));

        let o = OllamaClient::new("http://x".into(), "m".into());
        assert_eq!(o.timeout, Duration::from_secs(300));
        assert_eq!(o.with_timeout_secs(45).timeout, Duration::from_secs(45));

        let p = OpenAIClient::new("http://x".into(), "k".into(), "m".into());
        assert_eq!(p.timeout, Duration::from_secs(300));
        assert_eq!(p.with_timeout_secs(120).timeout, Duration::from_secs(120));
    }
}
