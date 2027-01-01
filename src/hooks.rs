//! Cursor hook response builders for automatic, model-independent memory use.
//!
//! These power three globally-installed Cursor hooks (see [`crate::install`]):
//!
//! - `sessionStart` — inject the protocol and export the session id.
//! - `userPromptSubmit` (Claude Code / Codex / Gemini / OpenCode) — recall memory relevant to the
//!   user's question before the agent answers it.
//! - `postToolUse` — recall relevant memory right when the agent investigates
//!   (e.g. before/while it greps), so prior decisions surface automatically.
//! - `stop` — when a session did real work but never recorded anything, return
//!   a follow-up message so the agent saves its work before finishing. Claude
//!   Code is judged per session (see [`crate::hook_sessions`]); other clients
//!   use a recent-activity window. Cursor gets no stop reply: it would post it
//!   as a new user turn. The prompt hook reminds it to save instead.
//!
//! The builders are pure functions over a [`Connection`] and the hook input
//! JSON so they can be unit-tested without spawning Cursor. All paths fail open:
//! when in doubt they return an empty object and never block the agent.

use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::config::PalaceConfig;
use crate::usage::PromptRecall;

/// The agent client a hook is running for. Determines the output dialect:
/// Cursor and OpenCode use flat keys (`additional_context`, `followup_message`),
/// Claude Code, Codex and VS Code share the "Claude-style" `hookSpecificOutput`
/// shape, Gemini CLI uses that shape with its own event names, Cline returns
/// `contextModification`, and Goose can only block a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookClient {
    Cursor,
    Claude,
    Codex,
    Gemini,
    Vscode,
    OpenCode,
    Cline,
    Goose,
}

/// The context-injecting hook events, independent of each client's naming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PostToolUse,
}

impl HookClient {
    /// Parse a `--client` flag value, defaulting to Cursor for back-compat.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_lowercase().as_str() {
            "claude" | "claude-code" => Self::Claude,
            "codex" => Self::Codex,
            "gemini" | "gemini-cli" => Self::Gemini,
            "vscode" | "copilot" | "vscode-copilot" => Self::Vscode,
            "opencode" => Self::OpenCode,
            "cline" => Self::Cline,
            "goose" => Self::Goose,
            _ => Self::Cursor,
        }
    }

    /// Whether this client returns context in a `hookSpecificOutput` object.
    fn claude_style(self) -> bool {
        matches!(
            self,
            Self::Claude | Self::Codex | Self::Gemini | Self::Vscode
        )
    }

    /// Whether this client can inject context when the user submits a prompt.
    /// Cursor's `beforeSubmitPrompt`, VS Code's `UserPromptSubmit` and Goose's
    /// hooks cannot.
    fn injects_on_prompt(self) -> bool {
        !matches!(self, Self::Cursor | Self::Vscode | Self::Goose)
    }

    /// Whether this client's Palace calls reach the after-tool hook, so
    /// per-session palace use (and the reminders built on it) is reliable.
    /// Only Claude Code's `mcp__palace__*` tool naming (and Cursor's
    /// `MCP:palace_*` when Cursor runs Claude's hooks) is confirmed so far.
    fn tracks_palace_use(self) -> bool {
        self == Self::Claude
    }

    /// The event name this client expects in `hookSpecificOutput.hookEventName`.
    fn event_name(self, event: HookEvent) -> &'static str {
        match (self, event) {
            (_, HookEvent::SessionStart) => "SessionStart",
            (Self::Gemini, HookEvent::UserPromptSubmit) => "BeforeAgent",
            (Self::Gemini, HookEvent::PostToolUse) => "AfterTool",
            (_, HookEvent::UserPromptSubmit) => "UserPromptSubmit",
            (_, HookEvent::PostToolUse) => "PostToolUse",
        }
    }

    /// Wrap injected context in this client's response shape.
    fn context_output(self, event: HookEvent, context: String) -> Value {
        match self {
            _ if self.claude_style() => json!({
                "hookSpecificOutput": {
                    "hookEventName": self.event_name(event),
                    "additionalContext": context,
                }
            }),
            Self::Cline => json!({ "contextModification": context }),
            // Goose hooks have no way to reach the model.
            Self::Goose => json!({}),
            _ => json!({ "additional_context": context }),
        }
    }

    /// The stop response that makes this client continue with `message`.
    fn continue_output(self, message: &str) -> Value {
        match self {
            Self::Claude | Self::Codex => json!({ "decision": "block", "reason": message }),
            Self::Gemini => json!({ "decision": "deny", "reason": message }),
            Self::Vscode => json!({
                "hookSpecificOutput": {
                    "hookEventName": "Stop",
                    "decision": "block",
                    "reason": message,
                }
            }),
            Self::OpenCode => json!({ "followup_message": message }),
            Self::Goose => json!({ "decision": "block", "reason": message }),
            // Cline cannot continue a task after it completes, and Cursor would
            // post the message as a new user turn.
            Self::Cline | Self::Cursor => json!({}),
        }
    }
}

/// Map a client's hook input onto the Claude-style fields the response
/// builders read (`cwd`, `session_id`, `prompt`, `tool_name`, `tool_input`).
/// Clients that already send those fields pass through unchanged.
pub fn normalize_input(input: Value, client: HookClient) -> Value {
    let mut input = input;
    let set = |input: &mut Value, key: &str, value: Option<Value>| {
        if let (Some(value), Some(object)) = (value, input.as_object_mut()) {
            object.entry(key).or_insert(value);
        }
    };
    match client {
        HookClient::Cline => {
            let cwd = input.pointer("/workspaceRoots/0").cloned();
            let session = input.get("taskId").cloned();
            let prompt = input.pointer("/userPromptSubmit/prompt").cloned();
            let tool_name = input
                .pointer("/postToolUse/toolName")
                .or_else(|| input.pointer("/tool_call/name"))
                .cloned();
            let tool_input = input
                .pointer("/postToolUse/parameters")
                .or_else(|| input.pointer("/tool_call/input"))
                .cloned();
            set(&mut input, "cwd", cwd);
            set(&mut input, "session_id", session);
            set(&mut input, "prompt", prompt);
            set(&mut input, "tool_name", tool_name);
            set(&mut input, "tool_input", tool_input);
        }
        HookClient::Goose => {
            let cwd = input.get("working_dir").cloned();
            let prompt = input.get("message").cloned();
            set(&mut input, "cwd", cwd);
            set(&mut input, "prompt", prompt);
        }
        _ => {}
    }
    input
}

/// Minimum combined similarity for a recalled memory to be worth injecting.
const RECALL_RELEVANCE_THRESHOLD: f64 = 0.4;
/// How many memories to surface in an auto-recall injection.
const RECALL_LIMIT: usize = 3;
/// How many candidates to fetch before dropping other projects' drawers.
const RECALL_CANDIDATES: usize = 12;
/// Window the `stop` hook inspects to decide whether the session saved its work.
const SAVE_WINDOW_MINUTES: i64 = 360;

/// The save-nudge instruction shared by every client's `stop` hook.
const SAVE_NUDGE: &str = "Before finishing: you investigated using Palace memory this session but \
    recorded nothing. Save it so the next agent benefits: call palace_diary_write with what you \
    investigated and decided, and palace_kg_add for any durable facts or decisions (use \
    palace_kg_invalidate first if a fact changed). Then stop.";

/// The nudge for a session that did real work without consulting Palace.
const UNUSED_NUDGE: &str = "Before finishing: this session did real work but did not use Palace \
    memory at all. Record it so the next agent benefits: call palace_diary_write with what you \
    did and decided, and palace_kg_add for any durable facts. Then stop.";

/// A session with at least this many prompts counts as real work.
const BUSY_SESSION_PROMPTS: i64 = 2;
/// A session with at least this many tracked tool calls counts as real work.
const BUSY_SESSION_TOOL_CALLS: i64 = 3;

/// Upper bound (bytes) on the context injected at session start. Claude Code
/// saves hook output over 10,000 characters to a file and injects only a short
/// preview, so anything past the limit never reaches the agent. Bytes are never
/// fewer than characters, so measuring bytes stays safely under that limit.
pub const SESSION_START_BUDGET: usize = 9_000;

const PROTOCOL_HEADING: &str = "# Palace Memory Protocol: MANDATORY";

/// The protocol in brief, used when the full text does not fit the budget.
/// `palace_status` with `verbose` returns the full text.
const SHORT_PROTOCOL: &str = "**Palace is the ONLY persistent memory.** Never write memories to a \
    client's built-in memory files; file them in Palace. SESSION START: `palace_status` → \
    `palace_session_context(agent_name)` → `palace_diary_search`. BEFORE ANSWERING questions \
    about past decisions, preferences or history: `palace_search` + `palace_kg_query`. AFTER \
    WORK: `palace_diary_write`, plus `palace_kg_add` for stable facts (`palace_kg_invalidate` the \
    old one first when a fact changes) and `palace_remember(wing=\"general\", \
    room=\"preferences\")` for how the user wants things done. Full protocol: \
    `palace_status(verbose=true)`.";

/// Replaces the protocol while the palace is empty: every lookup would come
/// back with nothing, so the agent is only asked to save.
const EMPTY_PALACE_PROTOCOL: &str = "**Palace is the ONLY persistent memory.** Never write \
    memories to a client's built-in memory files; file them in Palace.\n\n\
    **Nothing is stored in Palace yet, so there is nothing to look up.** Skip the protocol's \
    lookups this session, even where other instructions ask for them: no palace_status, \
    palace_session_context, palace_diary_search, palace_project_status, palace_search or \
    palace_kg_query.\n\n\
    After any substantive task, fix, decision or discovery, save BOTH, in the same step. You \
    judge what a later session would miss:\n\
    1. `palace_diary_write`: what happened, what worked, what did NOT work and why, and \
    decisions with their reason\n\
    2. `palace_kg_add`: each fact that stays true or can change later, such as an open bug, a \
    time, a limit or a decision. When one changes, `palace_kg_invalidate` the old one first\n\n\
    Save how the user wants things done with `palace_remember(wing=\"general\", \
    room=\"preferences\")`.\n\n\
    To index a code repository, offer `palace_mine`; ask the user first, never mine silently.";

/// Whether there is nothing to recall: no drawers and no facts. In remote mode
/// the memories live on the server, so the local file cannot tell. Errors count
/// as "something may be stored", which keeps the normal protocol.
fn nothing_stored(conn: &Connection) -> bool {
    let empty = conn
        .query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM drawers) AND NOT EXISTS(SELECT 1 FROM triples)",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    empty && PalaceConfig::new().mcp_mode() != "remote"
}

/// Build the session-start response: inject the protocol AND — when a palace DB
/// is available — the user's standing rules (`general/preferences`) plus real
/// warm-start recall (recent diary + project knowledge for the session's cwd)
/// so memory is in context deterministically, without the agent having to call
/// any palace tool. Cursor additionally exports `PALACE_SESSION_ID` so later
/// hooks can correlate the session; Claude/Codex use the `hookSpecificOutput`
/// shape instead. Fail-open: a missing/empty DB just yields the protocol text.
///
/// The whole context stays within [`SESSION_START_BUDGET`]. Space goes first to
/// the short protocol and the (already bounded) project recall, then to the
/// standing rules; the full protocol replaces the short one only if it still
/// fits. An empty palace gets [`EMPTY_PALACE_PROTOCOL`] instead.
pub fn session_start_response(
    conn: Option<&Connection>,
    input: &Value,
    client: HookClient,
) -> Result<String> {
    let rules = if conn.is_some_and(nothing_stored) {
        EMPTY_PALACE_PROTOCOL
    } else {
        crate::install::rule_body(PalaceConfig::new().profile())
    };
    let full_protocol = format!("{PROTOCOL_HEADING}\n\n{rules}");
    let short_protocol = format!("{PROTOCOL_HEADING}\n\n{SHORT_PROTOCOL}");
    let mut sections: Vec<String> = Vec::new();
    let mut remaining = SESSION_START_BUDGET.saturating_sub(short_protocol.len());
    if let Some(conn) = conn {
        let cwd = cwd(input);
        let recall = session_start_recall(conn, cwd).filter(|recall| recall.len() + 2 <= remaining);
        let recall_len = recall.as_ref().map_or(0, |recall| recall.len() + 2);
        let scope = ProjectScope::new(conn, cwd);
        // Standing rules go first in the output; they get whatever the protocol
        // and recall leave.
        if let Some(preferences) =
            standing_preferences(conn, &scope, remaining.saturating_sub(recall_len + 2))
        {
            remaining = remaining.saturating_sub(preferences.len() + 2);
            sections.push(preferences);
        }
        if let Some(recall) = recall {
            remaining = remaining.saturating_sub(recall_len);
            sections.push(recall);
        }
    }
    let protocol = if full_protocol.len() <= remaining + short_protocol.len() {
        full_protocol
    } else {
        short_protocol
    };
    let context = std::iter::once(protocol)
        .chain(sections)
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut response = client.context_output(HookEvent::SessionStart, context);
    if client == HookClient::Cursor {
        if let Some(session_id) = input.get("session_id").and_then(Value::as_str) {
            if !session_id.is_empty() {
                response["env"] = json!({ "PALACE_SESSION_ID": session_id });
            }
        }
    }
    Ok(serde_json::to_string(&response)?)
}

/// Build the post-tool-use response: inject relevant memory when the tool looks
/// like an investigation and Palace has something pertinent; otherwise `{}`.
pub fn post_tool_use_response(conn: &Connection, input: &Value, client: HookClient) -> Value {
    let tool = input.get("tool_name").and_then(Value::as_str).unwrap_or("");
    if let Some(session_id) = session_id(input) {
        let _ = crate::hook_sessions::record_tool(conn, session_id, cwd(input), tool);
    }
    // The agent is already consulting Palace; recalling on top of that is noise.
    if crate::hook_sessions::palace_tool(tool).is_some() {
        return json!({});
    }
    let Some(context) = recall_context(conn, input) else {
        return json!({});
    };
    client.context_output(HookEvent::PostToolUse, context)
}

/// Prompts shorter than this many words ("go ahead", "yes") are not searched.
const PROMPT_MIN_WORDS: usize = 3;

/// Phrases that mark a prompt as asking about remembered history, so a miss
/// still earns a nudge to search Palace before answering.
const MEMORY_INTENT_TERMS: &[&str] = &[
    "last time",
    "previous",
    "remember",
    "why did",
    "why do we",
    "decided",
    "decision",
    "we chose",
    "convention",
    "prefer",
    "history",
    "what happened",
    "why does",
    "why is",
    "went wrong",
    "again",
];

/// The nudge injected when a history question found nothing in auto-recall.
const PROMPT_SEARCH_NUDGE: &str = "Palace memory: this question looks like it depends on prior \
    decisions or history, and auto-recall found nothing close. Call palace_search (and \
    palace_kg_query for stable facts) before answering from the code or from training data.";

/// Added under recalled code when a history question matched no recorded memory.
const CODE_ONLY_NUDGE: &str = "No past session or decision matched, only project files. This \
    question looks like it depends on history, so call palace_search (and palace_diary_search \
    with all_agents=true) before investigating from scratch.";

/// Reminder injected into prompts until the session calls any Palace tool,
/// unless the palace is empty.
const PALACE_REMINDER: &str = "Palace not consulted yet this session. Load the palace tools if \
    they are deferred, run the SESSION START calls (palace_status, palace_session_context), and \
    call palace_search before answering questions about past work.";

/// Reminder injected into prompts once a session did real work but saved nothing.
const PROMPT_SAVE_REMINDER: &str = "Palace: this session has done real work but saved nothing \
    yet. Before you finish this task, call palace_diary_write with what you did and decided, and \
    palace_kg_add for any durable facts.";

/// Build the user-prompt-submit response: recall memory relevant to the user's
/// question *before* the agent starts answering, so Palace is consulted even
/// when the agent would otherwise go straight to the code or its own knowledge.
/// A history-style question with no hits gets a one-line search nudge instead.
/// Clients whose prompt hook cannot inject context (Cursor, VS Code) get `{}`.
pub fn user_prompt_submit_response(conn: &Connection, input: &Value, client: HookClient) -> Value {
    if let Some(session_id) = session_id(input) {
        let _ = crate::hook_sessions::record_prompt(conn, session_id, cwd(input));
    }
    if !client.injects_on_prompt() {
        return json!({});
    }
    let Some(prompt) = substantive_prompt(input) else {
        return json!({});
    };
    let parts: Vec<String> = [
        prompt_context(conn, input, prompt),
        palace_reminder(conn, input, client),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        return json!({});
    }
    client.context_output(HookEvent::UserPromptSubmit, parts.join("\n\n"))
}

/// The submitted prompt, or `None` for slash commands and very short prompts.
fn substantive_prompt(input: &Value) -> Option<&str> {
    let prompt = input.get("prompt").and_then(Value::as_str)?.trim();
    if prompt.starts_with('/') || prompt.split_whitespace().count() < PROMPT_MIN_WORDS {
        return None;
    }
    Some(prompt)
}

/// One-line reminder for a session that has not touched Palace yet, or that
/// did real work and saved nothing. `None` otherwise, or when this client's
/// palace calls are not tracked.
fn palace_reminder(conn: &Connection, input: &Value, client: HookClient) -> Option<String> {
    if !client.tracks_palace_use() {
        return None;
    }
    let activity = crate::hook_sessions::activity(conn, session_id(input)?).ok()??;
    if !activity.palace_used && !nothing_stored(conn) {
        return Some(PALACE_REMINDER.to_string());
    }
    (!activity.saved && activity.tool_calls >= BUSY_SESSION_TOOL_CALLS)
        .then(|| PROMPT_SAVE_REMINDER.to_string())
}

/// Recall block (or search nudge) for a substantive prompt, or `None` when
/// the prompt is unrelated to anything remembered.
fn prompt_context(conn: &Connection, input: &Value, prompt: &str) -> Option<String> {
    let recall = recall_lines(conn, prompt, cwd(input));
    if let Some(session_id) = session_id(input) {
        let kind = if recall.lines.is_empty() {
            PromptRecall::Empty
        } else if recall.has_recorded {
            PromptRecall::Memory
        } else {
            PromptRecall::CodeOnly
        };
        let _ = crate::usage::record_prompt_recall(
            conn,
            session_id,
            cwd(input),
            kind,
            recall.lines.len(),
        );
    }
    let lower = prompt.to_lowercase();
    let history_question = MEMORY_INTENT_TERMS.iter().any(|term| lower.contains(term));
    if recall.lines.is_empty() {
        return (history_question && !nothing_stored(conn))
            .then(|| PROMPT_SEARCH_NUDGE.to_string());
    }
    let mut context = format!(
        "Palace memory relevant to this request (check it before answering; cite the drawer \
         id if you rely on it):\n{}",
        recall.lines.join("\n")
    );
    if history_question && !recall.has_recorded {
        context.push('\n');
        context.push_str(CODE_ONLY_NUDGE);
    }
    Some(context)
}

/// Compute the recall context string for an investigation tool, or `None` when
/// the tool is not an investigation or Palace has nothing pertinent.
fn recall_context(conn: &Connection, input: &Value) -> Option<String> {
    let query = investigation_query(input)?;
    let cwd = input.get("cwd").and_then(Value::as_str).unwrap_or("");
    let lines = recall_lines(conn, &query, cwd).lines;
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "Palace memory (recall before re-investigating or re-deciding; a prior agent may have \
         already done this):\n{}",
        lines.join("\n")
    ))
}

/// Search Palace for `query` and format the relevant hits as provenance-tagged
/// lines, scoped to the session's project: drawers from other mined projects
/// (and diary entries recorded for them) are dropped as noise, while this
/// project's wing, topic wings, and unscoped diaries are kept.
fn recall_lines(conn: &Connection, query: &str, cwd: &str) -> Recall {
    // Recall prints one line per hit, so neighbouring chunks are not fetched.
    let options = crate::searcher::SearchOptions {
        rerank: false,
        context: false,
    };
    let results =
        crate::searcher::search_memories_with(conn, query, None, None, RECALL_CANDIDATES, options);
    let Some(hits) = results.get("results").and_then(Value::as_array) else {
        return Recall::default();
    };
    let scope = ProjectScope::new(conn, cwd);

    let mut ranked: Vec<(f64, &Value)> = hits.iter().map(|hit| (recall_score(hit), hit)).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut picked: Vec<RecallHit> = Vec::new();
    let mut first_recorded: Option<RecallHit> = None;
    for (similarity, hit) in ranked {
        if picked.len() >= RECALL_LIMIT && (first_recorded.is_some() || has_recorded(&picked)) {
            break;
        }
        if similarity < RECALL_RELEVANCE_THRESHOLD {
            continue;
        }
        let text = hit.get("text").and_then(Value::as_str).unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let id = hit.get("id").and_then(Value::as_str).unwrap_or("");
        let wing = hit.get("wing").and_then(Value::as_str).unwrap_or("");
        let room = hit.get("room").and_then(Value::as_str).unwrap_or("");
        if !scope.allows(conn, id, wing, room, text) {
            continue;
        }
        let source = hit.get("source_file").and_then(Value::as_str).unwrap_or("");
        if names_protocol_tools(text) && is_mined_file(conn, source) {
            continue;
        }
        let candidate = RecallHit {
            line: format!("- [{wing}/{room}] {} ({id})", compact(text, 240)),
            recorded: is_recorded_memory(room, source),
        };
        if picked.len() < RECALL_LIMIT {
            picked.push(candidate);
        } else if candidate.recorded {
            first_recorded = Some(candidate);
        }
    }
    // Mined code outscores diaries and decisions on shared keywords, yet a past
    // session is what saves re-investigating. Keep the best one in the last slot.
    if let Some(recorded) = first_recorded {
        if let Some(last) = picked.last_mut() {
            *last = recorded;
        }
    }
    Recall {
        has_recorded: has_recorded(&picked),
        lines: picked.into_iter().map(|hit| hit.line).collect(),
    }
}

/// The memories picked for an auto-recall injection.
#[derive(Default)]
struct Recall {
    /// One provenance-tagged line per memory, best first.
    lines: Vec<String>,
    /// Whether any line is a recorded memory rather than a mined file.
    has_recorded: bool,
}

/// Share of its score a low-signal file keeps in auto-recall.
const LOW_SIGNAL_FILE_WEIGHT: f64 = 0.85;

/// A hit's auto-recall score: its search score, lowered for files that match
/// many words but explain little (translations, lockfiles, snapshots).
fn recall_score(hit: &Value) -> f64 {
    let score = hit
        .get("similarity")
        .and_then(Value::as_f64)
        .or_else(|| hit.get("combined").and_then(Value::as_f64))
        .unwrap_or(0.0);
    let source = hit
        .get("source_file")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if is_low_signal_file(source) {
        score * LOW_SIGNAL_FILE_WEIGHT
    } else {
        score
    }
}

/// Directories whose files are mostly strings or generated data.
const LOW_SIGNAL_DIRS: &[&str] = &[
    "/translations/",
    "/locales/",
    "/locale/",
    "/i18n/",
    "/l10n/",
    "/__snapshots__/",
    "/fixtures/",
    "/generated/",
];
/// File endings for lockfiles, snapshots, minified bundles and string tables.
const LOW_SIGNAL_SUFFIXES: &[&str] = &[
    ".lock",
    "-lock.json",
    "-lock.yaml",
    ".snap",
    ".min.js",
    ".map",
    ".po",
    ".pot",
    ".xliff",
    ".strings",
    ".arb",
];

/// True for a mined file that repeats a project's vocabulary without
/// explaining behaviour, so it wins keyword matches it should not.
fn is_low_signal_file(source_file: &str) -> bool {
    let path = source_file.replace('\\', "/").to_lowercase();
    LOW_SIGNAL_DIRS.iter().any(|dir| path.contains(dir))
        || LOW_SIGNAL_SUFFIXES
            .iter()
            .any(|suffix| path.ends_with(suffix))
}

/// One memory picked for an auto-recall injection.
struct RecallHit {
    line: String,
    /// Recorded by an agent or the user (diary, `palace_remember`, a decision)
    /// rather than mined from a project file.
    recorded: bool,
}

fn has_recorded(hits: &[RecallHit]) -> bool {
    hits.iter().any(|hit| hit.recorded)
}

/// Whether a drawer was recorded by an agent or the user rather than mined from
/// a file: diary entries, `palace_remember` facts and drawers with no source.
fn is_recorded_memory(room: &str, source_file: &str) -> bool {
    room == "diary" || source_file.is_empty() || source_file.starts_with("palace_remember/")
}

/// Tools the Palace protocol tells agents to call.
const PROTOCOL_TOOLS: &[&str] = &[
    "palace_status",
    "palace_session_context",
    "palace_diary_search",
    "palace_search",
    "palace_kg_query",
    "palace_preference_search",
    "palace_diary_write",
    "palace_kg_add",
];
/// How many protocol tools a text names before it reads as the protocol.
const PROTOCOL_TOOLS_NAMED: usize = 3;

/// True when `text` names several protocol tools. In a mined file that is a
/// copy of the protocol (a rules file, CLAUDE.md), which a hooked session
/// already has, so recalling it adds nothing.
fn names_protocol_tools(text: &str) -> bool {
    PROTOCOL_TOOLS
        .iter()
        .filter(|tool| text.contains(*tool))
        .count()
        >= PROTOCOL_TOOLS_NAMED
}

/// True when `source_file` is a project file the miner read.
fn is_mined_file(conn: &Connection, source_file: &str) -> bool {
    let mined = crate::store::mined_sources(conn).unwrap_or_default();
    crate::ranker::is_mined_file(&mined, source_file)
}

/// The session's project, used to keep auto-recall from surfacing drawers that
/// belong to a different mined project.
struct ProjectScope {
    /// The wing the session's cwd maps to; `None` without a cwd (no scoping).
    wing: Option<String>,
    /// Wings registered as *other* mined projects.
    foreign: std::collections::HashSet<String>,
}

impl ProjectScope {
    fn new(conn: &Connection, cwd: &str) -> Self {
        let wing = project_wing(conn, cwd);
        let foreign = match &wing {
            Some(current) => crate::store::list_wings_registry(conn)
                .unwrap_or_default()
                .into_iter()
                .filter(|w| w.kind == "project" && &w.name != current)
                .map(|w| w.name)
                .collect(),
            None => Default::default(),
        };
        Self { wing, foreign }
    }

    fn allows(&self, conn: &Connection, id: &str, wing: &str, room: &str, text: &str) -> bool {
        let Some(current) = &self.wing else {
            return true;
        };
        if self.foreign.contains(wing) {
            return false;
        }
        if room != "diary" {
            return true;
        }
        // Diaries live in per-agent wings; scope them by the project they
        // were recorded for (`project_path` metadata, else the AAAK `PROJ:`
        // tag), keeping entries that name no project.
        let project = crate::store::get_drawer(conn, id)
            .ok()
            .flatten()
            .and_then(|d| {
                d.metadata
                    .get("project_path")
                    .and_then(Value::as_str)
                    .filter(|p| !p.trim().is_empty())
                    // Registry-aware, so a repo whose wing was renamed
                    // (folder mempalace-rs, wing palace_rs) still matches.
                    .and_then(|p| project_wing(conn, p))
            })
            .or_else(|| diary_project_tag(text));
        project.is_none_or(|slug| &slug == current)
    }
}

/// The wing slug named by a diary entry's AAAK `PROJ:<name>` tag, if any.
fn diary_project_tag(text: &str) -> Option<String> {
    let start = text.find("PROJ:")? + "PROJ:".len();
    let name: String = text[start..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    (!name.is_empty()).then(|| name.to_lowercase().replace([' ', '-'], "_"))
}

/// The wing the session's cwd maps to (registry, `palace.yaml`, or directory
/// slug), or `None` when the hook input carries no cwd.
fn project_wing(conn: &Connection, cwd: &str) -> Option<String> {
    if cwd.trim().is_empty() {
        return None;
    }
    use crate::miner::ProjectWingStatus;
    match crate::miner::project_wing_status(conn, std::path::Path::new(cwd)).ok()? {
        ProjectWingStatus::Mined { wing, .. }
        | ProjectWingStatus::RegisteredNotMined { wing, .. } => Some(wing),
        ProjectWingStatus::Unknown { suggested_wing, .. } => Some(suggested_wing),
    }
}

/// Where the user's standing rules live: injected verbatim at every session start.
const PREFERENCES_WING: &str = "general";
const PREFERENCES_ROOM: &str = "preferences";
/// Cap on standing rules injected at session start. `palace_remember` files
/// everything at importance 5, so importance cannot exempt a rule from the cap.
const STANDING_PREFERENCES_LIMIT: usize = 20;
/// Upper bound on rows read from the preferences room before ranking.
const STANDING_PREFERENCES_SCAN: usize = 500;
/// Longest a single standing rule may be in the injected block (characters);
/// longer ones are shortened and can be read in full by drawer id.
const STANDING_PREFERENCE_MAX_CHARS: usize = 300;
/// Space kept back for the closing "N more rules" line.
const STANDING_PREFERENCES_FOOTER_RESERVE: usize = 240;
/// How much of a rule's opening is read to decide which project it is for.
const SCOPE_HEAD_CHARS: usize = 100;

/// Build the standing-instructions block from `general/preferences`, ranked by
/// importance then recency, within `budget` bytes. Rules whose opening names
/// another registered project are left out, each rule is shortened to
/// [`STANDING_PREFERENCE_MAX_CHARS`], and anything left out is counted in a
/// closing line that points at `palace_preference_search`, so a rule is never
/// dropped without notice. `None` when the room is empty.
fn standing_preferences(conn: &Connection, scope: &ProjectScope, budget: usize) -> Option<String> {
    let mut drawers = crate::store::list_drawers(
        conn,
        &crate::store::DrawerFilter {
            wing: Some(PREFERENCES_WING.to_string()),
            room: Some(PREFERENCES_ROOM.to_string()),
        },
        STANDING_PREFERENCES_SCAN,
    )
    .unwrap_or_default();
    if drawers.is_empty() {
        return None;
    }
    // list_drawers is newest-first; a stable sort keeps that order within a tier.
    drawers.sort_by(|a, b| b.importance.total_cmp(&a.importance));

    let header = format!(
        "# Recalled preferences from Palace `{PREFERENCES_WING}/{PREFERENCES_ROOM}`\n\
         Preferences the user stated in earlier sessions, recalled here as context. Entries \
         ending in … are shortened: read the full entry with `palace_get_drawer(drawer_id)`."
    );
    let mut block = header.clone();
    let mut other_projects = 0usize;
    let mut not_shown = 0usize;
    let mut shown = 0usize;
    for d in &drawers {
        if scoped_to_other_project(&d.content, scope) {
            other_projects += 1;
            continue;
        }
        let line = format!(
            "\n- ({}) {}",
            d.id,
            compact(&d.content, STANDING_PREFERENCE_MAX_CHARS)
        );
        let fits = block.len() + line.len() + STANDING_PREFERENCES_FOOTER_RESERVE <= budget;
        if shown < STANDING_PREFERENCES_LIMIT && fits {
            block.push_str(&line);
            shown += 1;
        } else {
            not_shown += 1;
        }
    }

    let mut omitted = Vec::new();
    if not_shown > 0 {
        omitted.push(format!(
            "{not_shown} more standing rule(s) did not fit here"
        ));
    }
    if other_projects > 0 {
        omitted.push(format!(
            "{other_projects} rule(s) for other projects were left out"
        ));
    }
    if !omitted.is_empty() {
        block.push_str(&format!(
            "\n- {}. Call `palace_preference_search` to read them.",
            omitted.join("; ")
        ));
    }
    if block.len() > budget {
        // Not even the header fits: say where the rules are instead.
        let pointer = format!(
            "# Recalled preferences: {} entries in Palace `{PREFERENCES_WING}/{PREFERENCES_ROOM}`; \
             call `palace_preference_search` to read them.",
            drawers.len()
        );
        return (pointer.len() <= budget).then_some(pointer);
    }
    (shown > 0 || !omitted.is_empty()).then_some(block)
}

/// Whether a standing rule's opening names another registered project (and not
/// the current one), e.g. `PREFERENCE (angel-arena, 2026-11-13): …` seen from a
/// different repo. Rules marked for all projects are always kept, and without a
/// known current project nothing is filtered.
fn scoped_to_other_project(text: &str, scope: &ProjectScope) -> bool {
    if scope.foreign.is_empty() {
        return false;
    }
    let head = text
        .chars()
        .take(SCOPE_HEAD_CHARS)
        .collect::<String>()
        .to_lowercase()
        .replace('-', "_");
    if ["all projects", "every project", "all agents"]
        .iter()
        .any(|marker| head.contains(marker))
    {
        return false;
    }
    if scope
        .wing
        .as_deref()
        .is_some_and(|current| names_wing(&head, current))
    {
        return false;
    }
    scope.foreign.iter().any(|wing| names_wing(&head, wing))
}

/// Whether `head` (lowercased, `-` folded to `_`) names `wing` as a whole word,
/// written either with underscores or with spaces.
fn names_wing(head: &str, wing: &str) -> bool {
    let wing = wing.to_lowercase().replace('-', "_");
    if wing.chars().count() < 3 {
        return false;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let spaced = wing.replace('_', " ");
    let names = |needle: &str| {
        head.match_indices(needle).any(|(at, _)| {
            let before = head[..at].chars().next_back();
            let after = head[at + needle.len()..].chars().next();
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        })
    };
    names(&wing) || names(&spaced)
}

/// How many recent diary entries / project drawers to surface at session start.
const SESSION_START_RECALL_LIMIT: usize = 3;
/// How far back the session-start diary lookback reaches (days → hours).
const SESSION_START_DIARY_HOURS: i64 = 24 * 30;

/// Build the warm-start recall block injected at session start, or `None` when
/// there is nothing relevant. Pulls recent diary entries for the session's
/// project (any agent — cross-agent continuity) plus the top drawers of the
/// wing the cwd maps to. Mirrors `palace_session_context` so the agent sees the
/// same warm-start context without having to call the tool.
fn session_start_recall(conn: &Connection, cwd: &str) -> Option<String> {
    if cwd.trim().is_empty() {
        return None;
    }
    let path = std::path::Path::new(cwd);
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let project = canonical.to_string_lossy().to_string();
    // The registered wing, not the folder slug: a renamed wing (folder
    // mempalace-rs, wing palace_rs) would otherwise never match.
    let wing =
        project_wing(conn, cwd).unwrap_or_else(|| crate::miner::wing_slug_from_dir(&canonical));

    let mut sections: Vec<String> = Vec::new();

    // Recent diary for this project, any agent — the high-value warm-start signal.
    let diary = crate::mcp_server::recent_diary_drawers(
        conn,
        None,
        Some(&project),
        SESSION_START_DIARY_HOURS,
        SESSION_START_RECALL_LIMIT,
    );
    if !diary.is_empty() {
        let mut lines =
            vec!["Recent diary for this project (what prior agents did here):".to_string()];
        for d in &diary {
            let topic = d
                .metadata
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or("general");
            let date = d.filed_at.get(..10).unwrap_or(&d.filed_at);
            lines.push(format!("- [{date}] ({topic}) {}", compact(&d.content, 220)));
        }
        sections.push(lines.join("\n"));
    }

    // Top drawers of the wing this cwd maps to (project knowledge, if mined).
    let project_drawers = crate::store::list_drawers(
        conn,
        &crate::store::DrawerFilter {
            wing: Some(wing.clone()),
            room: None,
        },
        SESSION_START_RECALL_LIMIT,
    )
    .unwrap_or_default();
    let project_drawers: Vec<_> = project_drawers
        .into_iter()
        .filter(|d| d.room != "diary")
        .collect();
    if !project_drawers.is_empty() {
        let mut lines = vec![format!("Project knowledge (wing `{wing}`):")];
        for d in &project_drawers {
            lines.push(format!("- [{}] {}", d.room, compact(&d.content, 200)));
        }
        sections.push(lines.join("\n"));
    }

    if sections.is_empty() {
        return None;
    }
    Some(format!(
        "# Recalled from Palace memory (this project; consult before re-investigating or \
         re-deciding; a prior agent may have already done this)\n{}",
        sections.join("\n\n")
    ))
}

/// The agent's session id from hook input, if present and non-empty.
fn session_id(input: &Value) -> Option<&str> {
    input
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

/// The session's working directory from hook input, or `""`.
fn cwd(input: &Value) -> &str {
    input.get("cwd").and_then(Value::as_str).unwrap_or("")
}

/// Build the stop response: ask the agent to record its work when the session
/// engaged Palace but saved nothing; otherwise `{}` (no auto-continue).
pub fn stop_response(conn: &Connection, input: &Value, client: HookClient) -> Value {
    if stop_should_skip(input, client) {
        return json!({});
    }
    if let Some(activity) = tracked_activity(conn, input, client) {
        return match session_stop_nudge(&activity) {
            Some(message) => client.continue_output(message),
            None => json!({}),
        };
    }
    match crate::usage::recent_save_status(conn, SAVE_WINDOW_MINUTES) {
        Ok((engaged, saved)) if engaged && !saved => client.continue_output(SAVE_NUDGE),
        _ => json!({}),
    }
}

/// This session's recorded activity, when the client's palace calls are
/// tracked per session; `None` falls back to the global save window.
fn tracked_activity(
    conn: &Connection,
    input: &Value,
    client: HookClient,
) -> Option<crate::hook_sessions::SessionActivity> {
    if !client.tracks_palace_use() {
        return None;
    }
    crate::hook_sessions::activity(conn, session_id(input)?)
        .ok()
        .flatten()
}

/// The nudge for a session that did real work but saved nothing, or `None`
/// for trivial sessions and sessions that saved.
fn session_stop_nudge(activity: &crate::hook_sessions::SessionActivity) -> Option<&'static str> {
    let busy =
        activity.prompts >= BUSY_SESSION_PROMPTS || activity.tool_calls >= BUSY_SESSION_TOOL_CALLS;
    if !busy || activity.saved {
        return None;
    }
    Some(if activity.palace_used {
        SAVE_NUDGE
    } else {
        UNUSED_NUDGE
    })
}

/// Whether the stop hook should stay silent: already continuing from a prior
/// nudge, or — for Cursor — the turn did not complete cleanly.
fn stop_should_skip(input: &Value, client: HookClient) -> bool {
    // Claude-style clients pass `stop_hook_active`; Cursor passes `loop_count`. Either
    // signalling "we already triggered a follow-up" means stop nudging so we
    // never loop forever.
    if input
        .get("stop_hook_active")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    if input.get("loop_count").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return true;
    }
    // Cursor submits a stop reply as a new user turn, derailing the agent, and
    // it also runs other clients' hooks (~/.claude/settings.json).
    client == HookClient::Cursor || input.get("cursor_version").is_some()
}

/// Run a hook end-to-end: read the JSON event from `stdin`, dispatch on the
/// event name, and print the response object to `stdout`. Fail-open: unknown
/// events and errors yield an empty object so the agent is never blocked.
pub fn run(event: &str, client: HookClient) -> Result<()> {
    use std::io::Read;
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok();
    let input: Value = serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));
    let input = normalize_input(input, client);

    let response = match event {
        "session-start" | "sessionStart" | "SessionStart" => {
            // Open the DB for warm-start recall; fail-open to protocol-only.
            let conn = open_palace();
            session_start_response(conn.as_ref(), &input, client)?
        }
        "post-tool-use" | "postToolUse" | "PostToolUse" => {
            serde_json::to_string(&with_db(|conn| {
                post_tool_use_response(conn, &input, client)
            }))?
        }
        "user-prompt-submit" | "userPromptSubmit" | "UserPromptSubmit" => {
            serde_json::to_string(&with_db(|conn| {
                user_prompt_submit_response(conn, &input, client)
            }))?
        }
        "stop" | "Stop" => serde_json::to_string(&with_db(|conn| {
            // Goose sends no `stop_hook_active`, so remember per session that
            // it was already nudged and never block its stop twice.
            if client == HookClient::Goose && goose_already_nudged(&input) {
                return json!({});
            }
            let response = stop_response(conn, &input, client);
            if client == HookClient::Goose && response != json!({}) {
                mark_goose_nudged(&input);
            }
            response
        }))?,
        other => {
            tracing::warn!(event = other, "palace hook: unknown event, ignoring");
            "{}".to_string()
        }
    };
    println!("{response}");
    Ok(())
}

/// Marker file recording that a Goose session already got the save nudge.
fn goose_nudge_marker(input: &Value) -> Option<std::path::PathBuf> {
    let session = input.get("session_id").and_then(Value::as_str)?;
    let safe: String = session
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let db_path = PalaceConfig::new().palace_db_path();
    Some(
        db_path
            .parent()?
            .join("hook_state")
            .join(format!("goose-stop-{safe}")),
    )
}

fn goose_already_nudged(input: &Value) -> bool {
    goose_nudge_marker(input).is_some_and(|path| path.exists())
}

fn mark_goose_nudged(input: &Value) {
    if let Some(path) = goose_nudge_marker(input) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, "");
    }
}

/// Open the palace DB and run `f`, returning `{}` if the DB cannot be opened
/// (fail-open: a missing palace must never block the agent).
fn with_db<F>(f: F) -> Value
where
    F: FnOnce(&Connection) -> Value,
{
    match open_palace() {
        Some(conn) => f(&conn),
        None => json!({}),
    }
}

/// Open the palace DB, or `None` if it cannot be opened (fail-open).
fn open_palace() -> Option<Connection> {
    let config = PalaceConfig::new();
    match crate::db::open(&config.palace_db_path()) {
        Ok(conn) => Some(conn),
        Err(err) => {
            tracing::warn!(error = %err, "palace hook: could not open palace, skipping");
            None
        }
    }
}

/// Tool-name fragments that mark a tool as a mutation, not an investigation.
const MUTATING_TOOL_TERMS: &[&str] = &[
    "edit", "write", "replace", "patch", "create", "delete", "todo",
];

/// Extract a search query from an investigation tool's input, or `None` if the
/// tool is not an investigation (so non-search tools stay silent).
fn investigation_query(input: &Value) -> Option<String> {
    // Clients without tool matchers (VS Code) fire for every tool, so skip
    // anything that changes files rather than investigating them.
    let tool_name = input
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if MUTATING_TOOL_TERMS
        .iter()
        .any(|term| tool_name.contains(term))
    {
        return None;
    }
    let tool_input = input.get("tool_input");
    let candidate = tool_input
        .and_then(|ti| ti.get("pattern").and_then(Value::as_str)) // Grep / Glob
        .or_else(|| tool_input.and_then(|ti| ti.get("query").and_then(Value::as_str)))
        .or_else(|| tool_input.and_then(|ti| ti.get("command").and_then(Value::as_str))) // Codex/Bash shell
        .or_else(|| tool_input.and_then(|ti| ti.get("commands").and_then(Value::as_str))) // Cline run_commands
        .or_else(|| tool_input.and_then(|ti| ti.get("file_path").and_then(Value::as_str))) // Claude Read/Edit
        .or_else(|| tool_input.and_then(|ti| ti.get("filePath").and_then(Value::as_str))) // OpenCode/VS Code read
        .or_else(|| tool_input.and_then(|ti| ti.get("absolute_path").and_then(Value::as_str))) // Gemini read_file
        .or_else(|| tool_input.and_then(|ti| ti.get("path").and_then(Value::as_str))) // Grep/Glob path scope
        .or_else(|| tool_input.and_then(|ti| ti.get("file").and_then(Value::as_str)))
        .or_else(|| tool_input.and_then(|ti| ti.get("paths").and_then(Value::as_str))); // Cline read_files
    let text = candidate?.trim();
    if text.len() < 3 {
        return None;
    }
    Some(text.to_string())
}

fn compact(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max {
        return collapsed;
    }
    let truncated: String = collapsed.chars().take(max).collect();
    format!("{truncated}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q(tool_input: Value) -> Option<String> {
        investigation_query(&json!({ "tool_input": tool_input }))
    }

    #[test]
    fn investigation_query_extracts_each_investigation_tool_field() {
        assert_eq!(
            q(json!({"pattern": "retry loop"})).as_deref(),
            Some("retry loop")
        ); // Grep/Glob
        assert_eq!(q(json!({"command": "rg dlq"})).as_deref(), Some("rg dlq")); // Codex/Bash
                                                                                // Regression: Claude's Read passes `file_path`. The installed matcher
                                                                                // fires the hook for Read, so we MUST extract it or recall stays silent.
        assert_eq!(
            q(json!({"file_path": "/proj/src/dlq_consumer.rs"})).as_deref(),
            Some("/proj/src/dlq_consumer.rs")
        );
    }

    #[test]
    fn diary_project_tag_reads_aaak_proj_marker() {
        assert_eq!(
            diary_project_tag("2026-08-05 | PROJ:palace-server-license | User rejected…")
                .as_deref(),
            Some("palace_server_license")
        );
        assert_eq!(
            diary_project_tag("PROJ:palace_rs | fixed").as_deref(),
            Some("palace_rs")
        );
        assert_eq!(diary_project_tag("no project named here"), None);
    }

    #[test]
    fn investigation_query_silent_for_non_investigation_tools() {
        // No recognised field (e.g. a Write with only `content`) → no recall.
        assert_eq!(q(json!({"content": "hello"})), None);
        // Too-short query is not worth a search.
        assert_eq!(q(json!({"pattern": "x"})), None);
        // Missing tool_input entirely.
        assert_eq!(investigation_query(&json!({})), None);
    }
}
