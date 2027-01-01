//! MCP Server — stdio JSON-RPC tool loop for AI coding assistants.
//!
//! Install: claude mcp add palace -- palace mcp

use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::Instant;
use tracing::{error, info, warn};

use crate::config::PalaceConfig;
use crate::dialect::AAAK_SPEC;
use crate::knowledge_graph as kg;
use crate::palace_graph;
use crate::searcher::SearchOptions;
use crate::store::{
    add_drawer_with_id, check_duplicate, count_drawers, delete_drawer, diary_id, get_drawer,
    list_drawers, preference_search_filtered, room_counts, taxonomy, update_drawer_content,
    wing_counts, DrawerFilter,
};

/// Run the MCP stdio server. Blocks until stdin closes.
pub fn run() -> Result<()> {
    let config = PalaceConfig::new();

    // Remote mode: act as a transparent stdio→HTTP proxy to a shared palace-server.
    if config.mcp_mode() == "remote" {
        let url = config.remote_endpoint_url().ok_or_else(|| {
            anyhow::anyhow!(
                "Remote MCP mode is on but no endpoint is set. Run: palace remote set --endpoint <url>"
            )
        })?;
        let key = config.remote_api_key().ok_or_else(|| {
            anyhow::anyhow!(
                "Remote MCP mode is on but no API key is set. Run: palace remote set --endpoint <url> --api-key <key>"
            )
        })?;
        return crate::remote::run(&url, &key);
    }

    let db_path = config.palace_db_path();

    // Open palace DB (or create if first run)
    let conn = match crate::db::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            error!(error = %e, "Palace MCP: failed to open database");
            return Err(e);
        }
    };

    info!(palace = %db_path.display(), "Palace MCP server starting");

    // Start loading the embedding model now, off the request path — otherwise
    // the 23-90MB HuggingFace download (on a cold cache) plus ONNX session
    // build happens inside whichever tool call touches embeddings first,
    // which can exceed that call's timeout on its own.
    crate::embedder::warm_up_in_background();

    let session = crate::usage::UsageSession::new();

    let stdin = io::stdin();
    let stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }

        let request: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": {"code": -32700, "message": format!("Parse error: {e}")}
                });
                let mut out = stdout.lock();
                writeln!(out, "{}", err)?;
                out.flush()?;
                continue;
            }
        };

        if let Some(response) = handle_request(&conn, &config, &session, &request) {
            let mut out = stdout.lock();
            writeln!(out, "{response}")?;
            out.flush()?;
        }
    }

    // stdin closed. Let a model load that is still in flight finish first:
    // exiting mid-load crashes ONNX Runtime on teardown.
    crate::embedder::wait_for_warm_up(std::time::Duration::from_secs(60));
    Ok(())
}

/// Set by the Claude Code plugin's MCP config: its session-start hook sends the
/// protocol, so the server need not repeat it.
const SESSION_HOOKS_ENV: &str = "PALACE_SESSION_HOOKS";

/// Server instructions when a hook sends the protocol. Subagents get these but
/// no session-start message, so they still say when to search and save.
const HOOKED_INSTRUCTIONS: &str = "Palace is the memory across sessions, and the only place to \
    save memories. Its rules come in the session-start message; follow those. Without that message \
    (for example in a subagent): call palace_search before you investigate or answer from the \
    past, and palace_diary_write for what a later session would need.";

/// Build the MCP `initialize` result, including `instructions`.
///
/// Clients that honor `InitializeResult.instructions` (Claude Desktop/Cowork,
/// Claude Code, and others) inject this text into the agent's system prompt at
/// session start. This is the only channel that reaches every project on
/// clients without hook support (Claude Desktop/Cowork), so the memory
/// protocol is advertised here rather than relying solely on hooks, rule
/// files, or per-project CLAUDE.md edits. With `hooks_send_rules` a session-start
/// hook already delivers the protocol, so only [`HOOKED_INSTRUCTIONS`] is sent.
fn initialize_result(
    protocol_version: &str,
    profile: crate::config::Profile,
    hooks_send_rules: bool,
) -> Value {
    let instructions = if hooks_send_rules {
        HOOKED_INSTRUCTIONS.to_string()
    } else {
        format!(
            "{}\n\nNOTE FOR CLIENTS THAT DEFER MCP TOOLS (e.g. Claude Desktop/Cowork): the palace_* tools may need to be loaded via tool search before use. Load the protocol tools in ONE batch first: palace_status, palace_session_context, palace_diary_search, palace_project_status, palace_search, palace_kg_query, palace_preference_search, palace_diary_write, palace_kg_add.",
            crate::dialect::palace_protocol(profile)
        )
    };
    json!({
        "protocolVersion": protocol_version,
        "capabilities": {"tools": {}, "prompts": {}},
        "serverInfo": {"name": "palace", "version": env!("CARGO_PKG_VERSION")},
        "instructions": instructions,
    })
}

fn handle_request(
    conn: &Connection,
    config: &PalaceConfig,
    session: &crate::usage::UsageSession,
    req: &Value,
) -> Option<String> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_default();
    let req_id = req.get("id").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(|value| value.as_str())
                .unwrap_or("2024-11-05");
            let client = params
                .pointer("/clientInfo/name")
                .and_then(|value| value.as_str());
            // Best-effort and local only: counts sessions for the feedback hint.
            let _ = crate::feedback::note_mcp_session(conn, client);
            let hooks_send_rules = std::env::var(SESSION_HOOKS_ENV).is_ok_and(|v| v == "1");
            Some(initialize_result(
                protocol_version,
                config.profile(),
                hooks_send_rules,
            ))
        }
        "notifications/initialized" => return None,
        "tools/list" => Some(json!({"tools": tool_list()})),
        "prompts/list" => Some(json!({"prompts": prompt_list()})),
        "prompts/get" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            match prompt_get(config, name) {
                Some(result) => Some(result),
                None => {
                    return Some(
                        serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {"code": -32602, "message": format!("Unknown prompt: {name}")}
                        }))
                        .unwrap(),
                    )
                }
            }
        }
        "tools/call" => {
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_default();
            let progress_token = params
                .get("_meta")
                .and_then(|meta| meta.get("progressToken"))
                .cloned();

            // `palace_mine` can run for a long time on larger projects, and
            // the stdio loop below only writes the final response once the
            // whole call returns — with no progress notifications, a slow
            // mine looks indistinguishable from a hung server. When the
            // client opts in via `_meta.progressToken`, stream
            // `notifications/progress` lines to stdout as each file is
            // mined instead of staying silent for the whole call.
            let result = if tool_name == "palace_mine" {
                if let Some(token) = progress_token {
                    let start = Instant::now();
                    let mut on_progress =
                        |phase: crate::miner::MinePhase, done: usize, total: usize| {
                            let notification = progress_notification(&token, phase, done, total);
                            let mut out = io::stdout().lock();
                            let _ = writeln!(out, "{notification}");
                            let _ = out.flush();
                        };
                    let result = mine_with_progress(config, &args, &mut on_progress);
                    if let Err(err) = crate::usage::record_event(
                        conn,
                        session,
                        tool_name,
                        &args,
                        &result,
                        start.elapsed(),
                    ) {
                        warn!(error = %err, "Palace MCP: failed to record usage event");
                    }
                    result
                } else {
                    dispatch_tool_with_usage(conn, config, session, tool_name, &args)
                }
            } else {
                dispatch_tool_with_usage(conn, config, session, tool_name, &args)
            };

            Some(json!({
                "content": [{"type": "text", "text": serde_json::to_string_pretty(&result).unwrap_or_default()}]
            }))
        }
        _ => {
            return Some(
                serde_json::to_string(&json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": format!("Unknown method: {method}")}
                }))
                .unwrap(),
            )
        }
    };

    result.map(|r| {
        serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": r,
        }))
        .unwrap()
    })
}

pub fn dispatch_tool_with_usage(
    conn: &Connection,
    config: &PalaceConfig,
    session: &crate::usage::UsageSession,
    name: &str,
    args: &Value,
) -> Value {
    let start = Instant::now();
    let result = dispatch_tool(conn, config, name, args);
    if let Err(err) =
        crate::usage::record_event(conn, session, name, args, &result, start.elapsed())
    {
        warn!(error = %err, "Palace MCP: failed to record usage event");
    }
    result
}

pub fn dispatch_tool(conn: &Connection, config: &PalaceConfig, name: &str, args: &Value) -> Value {
    // A cutover made by another process changes the palace's model; follow it.
    if let Err(err) = crate::embedding_migration::sync_active_model(conn) {
        warn!(error = %err, "Palace MCP: cannot use this palace's embedding model");
    }
    match name {
        "palace_status" => tool_status(conn, config, args),
        "palace_list_wings" => tool_list_wings(conn),
        "palace_create_wing" => tool_create_wing(conn, args),
        "palace_rename_wing" => tool_rename_wing(conn, args),
        "palace_project_status" => tool_project_status(conn, args),
        "palace_mine" => tool_mine(config, args, None),
        "palace_list_rooms" => tool_list_rooms(conn, args),
        "palace_get_taxonomy" => tool_get_taxonomy(conn),
        "palace_get_aaak_spec" => json!({"aaak_spec": AAAK_SPEC}),
        "palace_search" => tool_search(conn, args),
        "palace_check_duplicate" => tool_check_duplicate(conn, args),
        "palace_add_drawer" => tool_add_drawer(conn, args),
        "palace_delete_drawer" => tool_delete_drawer_tool(conn, args),
        "palace_kg_query" => tool_kg_query(conn, args),
        "palace_kg_add" => tool_kg_add(conn, args),
        "palace_kg_invalidate" => tool_kg_invalidate(conn, args),
        "palace_kg_timeline" => tool_kg_timeline(conn, args),
        "palace_kg_stats" => tool_kg_stats(conn),
        "palace_seed_adoption_facts" => tool_seed_adoption_facts(conn, args),
        "palace_traverse" => tool_traverse(conn, args),
        "palace_find_tunnels" => tool_find_tunnels(conn, args),
        "palace_graph_stats" => tool_graph_stats(conn),
        "palace_create_tunnel" => tool_create_tunnel(conn, args),
        "palace_list_tunnels" => tool_list_tunnels(conn, args),
        "palace_delete_tunnel" => tool_delete_tunnel(conn, args),
        "palace_follow_tunnels" => tool_follow_tunnels(conn, args),
        "palace_get_drawer" => tool_get_drawer(conn, args),
        "palace_list_drawers" => tool_list_drawers(conn, args),
        "palace_update_drawer" => tool_update_drawer(conn, args),
        "palace_hook_settings" => json!({"save_enabled": true, "precompact_enabled": true}),
        "palace_memories_filed_away" => json!({"success": true}),
        "palace_list_agents" => tool_list_agents(conn),
        "palace_diary_write" => tool_diary_write(conn, args),
        "palace_diary_read" => tool_diary_read(conn, args),
        "palace_diary_search" => tool_diary_search(conn, args),
        "palace_session_context" => tool_session_context(conn, config, args),
        "palace_gain" => tool_gain(conn, args),
        "palace_verify" => tool_verify(conn, config),
        "palace_recall_check" => tool_recall_check(conn, args),
        "palace_conflicts" => tool_conflicts(conn, args),
        "palace_remember" => tool_remember(conn, args),
        "palace_forget" => tool_forget(conn, args),
        "palace_explain" => tool_explain(conn, args),
        "palace_preference_search" => tool_preference_search(conn, args),
        "palace_export" => tool_export(conn),
        "palace_import" => tool_import(conn, args),
        "palace_upgrade_embeddings" => tool_upgrade_embeddings(conn, args),
        "palace_embeddings" => tool_embeddings(conn, config, args),
        "palace_prune" => tool_prune(conn, args),
        "palace_memory_report" => tool_memory_report(conn, config, args),
        _ => json!({"error": format!("Unknown tool: {name}")}),
    }
}

// ── Tool implementations ──────────────────────────────────────────────────

#[allow(dead_code)]
fn no_palace() -> Value {
    json!({
        "error": "No palace found",
        "hint": "Run: palace init <dir> && palace mine <dir>",
    })
}

/// Palace overview. Compact by default, since agents call it at the start of
/// every session: the protocol already arrives via MCP instructions and rule
/// files, and the AAAK spec via `palace_get_aaak_spec`. `verbose: true` adds
/// per-room counts, the protocol text, and the AAAK spec.
fn tool_status(conn: &Connection, config: &PalaceConfig, args: &Value) -> Value {
    let verbose = args
        .get("verbose")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let count = count_drawers(conn).unwrap_or(0);
    let wings = wing_counts(conn).unwrap_or_default();

    // Surface recent diary entries for any known agent (warm-start context).
    let cutoff = crate::clock::ago_rfc3339(crate::clock::hours(24));
    let last_session: Vec<Value> = wings
        .keys()
        .filter(|w| w.starts_with("wing_diary__"))
        .flat_map(|wing| {
            let filter = DrawerFilter {
                wing: Some(wing.clone()),
                room: Some("diary".to_string()),
            };
            crate::store::list_drawers(conn, &filter, 10000)
                .unwrap_or_default()
                .into_iter()
                .filter(|d| d.filed_at >= cutoff)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .take(3)
        .map(|d| {
            json!({
                "agent": d.metadata.get("agent").and_then(|v| v.as_str()).unwrap_or(""),
                "topic": d.metadata.get("topic").and_then(|v| v.as_str()).unwrap_or("general"),
                "timestamp": d.filed_at,
                "session_id": d.metadata.get("session_id").and_then(|v| v.as_str()).unwrap_or(""),
                "project_path": d.metadata.get("project_path").and_then(|v| v.as_str()).unwrap_or(""),
                "text": compact_text(&d.content, 200),
            })
        })
        .collect();

    let mut response = json!({
        "total_drawers": count,
        "wings": wings,
        "palace_path": config.palace_db_path().to_string_lossy(),
        "profile": config.profile().as_str(),
        "embedding_model": crate::embedder::active_model().id,
    });
    if let Some(notice) = embedding_notice(conn, config) {
        response["embedding_migration"] = json!(notice);
    }
    if verbose {
        let rooms = room_counts(conn, None)
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, json!(v)))
            .collect::<serde_json::Map<_, _>>();
        response["rooms"] = json!(rooms);
        response["protocol"] = json!(crate::dialect::palace_protocol(config.profile()));
        response["aaak_dialect"] = json!(AAAK_SPEC);
    } else {
        response["more"] =
            json!("Pass verbose=true for per-room counts, the protocol text, and the AAAK spec.");
    }

    if !last_session.is_empty() {
        response["last_session"] = json!(last_session);
    }

    response
}

/// Human-readable inventory of palace memory. Non-developer friendly: shows
/// the active profile, per-wing/room breakdown, and recent activity — no UI needed.
fn tool_memory_report(conn: &Connection, config: &PalaceConfig, args: &Value) -> Value {
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
    let wing_filter = str_arg(args, "wing");

    let total = count_drawers(conn).unwrap_or(0);
    let all_wings = wing_counts(conn).unwrap_or_default();

    let mut wings_report: Vec<Value> = all_wings
        .iter()
        .filter(|(wing, _)| {
            wing_filter
                .as_deref()
                .is_none_or(|only| only == wing.as_str())
        })
        .map(|(wing, dcount)| {
            let rooms = room_counts(conn, Some(wing.as_str()))
                .unwrap_or_default()
                .into_iter()
                .map(|(room, c)| json!({"room": room, "drawers": c}))
                .collect::<Vec<_>>();
            json!({"wing": wing, "drawers": dcount, "rooms": rooms})
        })
        .collect();
    wings_report.sort_by(|a, b| {
        b["drawers"]
            .as_i64()
            .unwrap_or(0)
            .cmp(&a["drawers"].as_i64().unwrap_or(0))
    });

    // Recent diary activity across all diary wings, newest first.
    let mut recent: Vec<_> = all_wings
        .keys()
        .filter(|w| w.starts_with("wing_diary__"))
        .flat_map(|wing| {
            let filter = DrawerFilter {
                wing: Some(wing.clone()),
                room: Some("diary".to_string()),
            };
            crate::store::list_drawers(conn, &filter, 10000).unwrap_or_default()
        })
        .collect();
    recent.sort_by(|a, b| b.filed_at.cmp(&a.filed_at));
    let recent_activity: Vec<Value> = recent
        .into_iter()
        .take(limit)
        .map(|d| {
            json!({
                "topic": d.metadata.get("topic").and_then(|v| v.as_str()).unwrap_or("general"),
                "timestamp": d.filed_at,
                "text": compact_text(&d.content, 160),
            })
        })
        .collect();

    json!({
        "profile": config.profile().as_str(),
        "total_drawers": total,
        "wing_count": wings_report.len(),
        "wings": wings_report,
        "recent_activity": recent_activity,
        "palace_path": config.palace_db_path().to_string_lossy(),
    })
}

fn tool_gain(conn: &Connection, args: &Value) -> Value {
    if let Some(record) = args.get("record") {
        let feedback = crate::gain::FeedbackRecord {
            query_id: match str_arg(record, "query_id") {
                Some(value) => value,
                None => return json!({"success": false, "error": "record.query_id is required"}),
            },
            drawer_id: match str_arg(record, "drawer_id") {
                Some(value) => value,
                None => return json!({"success": false, "error": "record.drawer_id is required"}),
            },
            verdict: match str_arg(record, "verdict") {
                Some(value) => value,
                None => return json!({"success": false, "error": "record.verdict is required"}),
            },
            note: str_arg(record, "note"),
        };
        return match crate::gain::record_feedback(conn, &feedback) {
            Ok(()) => json!({"success": true, "recorded": feedback}),
            Err(err) => json!({"success": false, "error": err.to_string()}),
        };
    }

    let project = str_arg(args, "project");
    let since_text = str_arg(args, "since").unwrap_or_else(|| "30d".to_string());
    let since = match crate::gain::SinceWindow::parse(&since_text) {
        Ok(window) => window,
        Err(err) => return json!({"error": err.to_string()}),
    };
    if bool_arg(args, "reset") {
        return match crate::gain::reset(conn, project.as_deref()) {
            Ok(deleted) => json!({"success": true, "deleted": deleted, "project": project}),
            Err(err) => json!({"success": false, "error": err.to_string()}),
        };
    }

    let options = crate::gain::GainOptions { project, since };
    if bool_arg(args, "history") {
        let limit = int_arg(args, "limit").unwrap_or(20).max(0) as usize;
        return match crate::gain::history(conn, &options, limit) {
            Ok(events) => json!({"history": events}),
            Err(err) => json!({"error": err.to_string()}),
        };
    }

    match crate::gain::summarize(conn, &options) {
        Ok(report) => json!(report),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn tool_verify(conn: &Connection, config: &PalaceConfig) -> Value {
    let drawer_count = count_drawers(conn).unwrap_or(0);
    let unembedded = crate::store::count_unembedded(conn).unwrap_or(0);
    let corrupted_embeddings = count_corrupted_embeddings(conn);
    let db_integrity = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
        .unwrap_or_else(|_| "not checked".to_string());
    let model_cached = embedding_model_cached();
    let tools = tool_names();
    let required_tools = [
        "palace_status",
        "palace_search",
        "palace_preference_search",
        "palace_recall_check",
        "palace_conflicts",
        "palace_diary_write",
    ];
    let missing_tools = required_tools
        .iter()
        .filter(|name| !tools.iter().any(|tool| tool == **name))
        .copied()
        .collect::<Vec<_>>();
    let ok = missing_tools.is_empty() && db_integrity == "ok" && corrupted_embeddings == 0;

    json!({
        "ok": ok,
        "mcp": {
            "server_name": "palace",
            "version": env!("CARGO_PKG_VERSION"),
            "tools": tools,
            "missing_required_tools": missing_tools,
        },
        "database": {
            "path": config.palace_db_path().to_string_lossy(),
            "drawer_count": drawer_count,
            "unembedded_drawers": unembedded,
            "corrupted_embeddings": corrupted_embeddings,
            "integrity": db_integrity,
        },
        "model": {
            "id": crate::embedder::active_model().id,
            "name": crate::embedder::active_model().name,
            "precision": crate::embedder::active_model().precision,
            "cached": model_cached,
            "cold_start_note": if model_cached {
                "model is cached; normal search should avoid download latency"
            } else {
                "first embedding search may download and warm the model"
            },
        },
        "reranker": {
            "enabled": crate::reranker::should_rerank(false),
            "model": crate::reranker::model_name(),
            "cold_start_note": "local interaction reranker has no remote dependency",
        },
    })
}

fn tool_recall_check(conn: &Connection, args: &Value) -> Value {
    let checks = match args.get("checks").and_then(Value::as_array) {
        Some(checks) if !checks.is_empty() => checks,
        _ => return json!({"ok": false, "error": "checks array is required"}),
    };
    let limit = int_arg(args, "limit").unwrap_or(5).max(1) as usize;
    let mut passed = 0usize;
    let mut rows = Vec::new();

    for check in checks {
        let query = check
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let expected_source = check
            .get("expected_source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if query.is_empty() || expected_source.is_empty() {
            rows.push(json!({
                "query": query,
                "expected_source": expected_source,
                "passed": false,
                "error": "query and expected_source are required",
            }));
            continue;
        }
        let filter = DrawerFilter {
            wing: check
                .get("wing")
                .and_then(Value::as_str)
                .map(str::to_string),
            room: check
                .get("room")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
        let results = match crate::ranker::hybrid_search(conn, query, None, &filter, limit) {
            Ok(results) => results,
            Err(err) => {
                rows.push(json!({
                    "query": query,
                    "expected_source": expected_source,
                    "passed": false,
                    "error": err.to_string(),
                }));
                continue;
            }
        };
        let rank = results
            .iter()
            .position(|result| result.drawer.source_file == expected_source)
            .map(|idx| idx + 1);
        let check_passed = rank.is_some();
        if check_passed {
            passed += 1;
        }
        rows.push(json!({
            "query": query,
            "expected_source": expected_source,
            "passed": check_passed,
            "rank": rank,
            "top_source": results.first().map(|result| result.drawer.source_file.clone()),
            "top_similarity": results.first().map(|result| result.drawer.similarity),
        }));
    }

    let failed = checks.len().saturating_sub(passed);
    json!({
        "ok": failed == 0,
        "passed": passed,
        "failed": failed,
        "checks": rows,
    })
}

fn tool_conflicts(conn: &Connection, args: &Value) -> Value {
    let entity = str_arg(args, "entity");
    match find_conflicts(conn, entity.as_deref()) {
        Ok(conflicts) => json!({
            "entity": entity,
            "count": conflicts.len(),
            "conflicts": conflicts,
        }),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn tool_list_wings(conn: &Connection) -> Value {
    match crate::store::list_wings_registry(conn) {
        Ok(wings) => json!({"wings": wings}),
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Declare a wing in the registry. Used to create a topic wing for non-repo
/// work (e.g. sales) or to pre-declare a project wing before mining.
fn tool_create_wing(conn: &Connection, args: &Value) -> Value {
    let raw_name = match str_arg(args, "name") {
        Some(n) => n,
        None => return json!({"success": false, "error": "name is required"}),
    };
    let name = crate::config::normalize_wing_name(&raw_name);
    if name.is_empty() {
        return json!({"success": false, "error": "name normalizes to an empty wing"});
    }
    let kind = str_arg(args, "kind").unwrap_or_else(|| "topic".to_string());
    if kind != "topic" && kind != "project" {
        return json!({"success": false, "error": "kind must be 'topic' or 'project'"});
    }
    let description = str_arg(args, "description").unwrap_or_default();
    let project_path = str_arg(args, "project_path");

    match crate::store::upsert_wing(conn, &name, &kind, &description, project_path.as_deref()) {
        Ok(()) => match crate::store::get_wing(conn, &name) {
            Ok(Some(record)) => json!({"success": true, "wing": record}),
            Ok(None) => json!({"success": true, "wing": {"name": name, "kind": kind}}),
            Err(e) => json!({"success": false, "error": e.to_string()}),
        },
        Err(e) => json!({"success": false, "error": e.to_string()}),
    }
}

/// Rename a wing, or merge it into an existing one, and keep the project's
/// `palace.yaml` pointing at it.
fn tool_rename_wing(conn: &Connection, args: &Value) -> Value {
    let (Some(from), Some(to)) = (str_arg(args, "from"), str_arg(args, "to")) else {
        return json!({"success": false, "error": "from and to are required"});
    };
    let report = match crate::wings::rename_wing(conn, &from, &to) {
        Ok(report) => report,
        Err(e) => return json!({"success": false, "error": e.to_string()}),
    };
    let palace_yaml = report.project_path.as_deref().and_then(|dir| {
        crate::wings::sync_palace_yaml(std::path::Path::new(dir), &report.from, &report.to)
            .ok()
            .flatten()
    });
    let mut result = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
    result["success"] = json!(true);
    if let Some(path) = palace_yaml {
        result["palace_yaml_updated"] = json!(path.to_string_lossy());
    }
    result
}

/// Report whether the current project/topic is known to the palace, with a
/// recommendation the agent can act on (mine the repo, or create a topic wing).
fn tool_project_status(conn: &Connection, args: &Value) -> Value {
    use crate::miner::ProjectWingStatus;
    let project_path = match str_arg(args, "project_path") {
        Some(p) => p,
        None => return json!({"error": "project_path is required"}),
    };
    let wing_override = str_arg(args, "wing");
    let path = std::path::Path::new(&project_path);

    let status = match crate::miner::project_wing_status(conn, path) {
        Ok(s) => s,
        Err(e) => return json!({"error": e.to_string()}),
    };

    // If the caller named a specific wing and the path lookup is Unknown,
    // report on that named wing instead (e.g. a non-repo topic wing).
    let status = match (&status, &wing_override) {
        (
            ProjectWingStatus::Unknown {
                has_palace_yaml, ..
            },
            Some(w),
        ) => match crate::store::get_wing(conn, w) {
            Ok(Some(r)) if r.last_mined_at.is_some() || r.drawer_count > 0 => {
                ProjectWingStatus::Mined {
                    wing: r.name,
                    drawers: r.drawer_count,
                    last_mined_at: r.last_mined_at,
                }
            }
            Ok(Some(r)) => ProjectWingStatus::RegisteredNotMined {
                wing: r.name,
                drawers: r.drawer_count,
            },
            _ => ProjectWingStatus::Unknown {
                suggested_wing: w.clone(),
                has_palace_yaml: *has_palace_yaml,
            },
        },
        _ => status,
    };

    let recommendation = match &status {
        ProjectWingStatus::Mined { .. } => "ready: memories are available for this wing",
        ProjectWingStatus::RegisteredNotMined { .. } => {
            "registered but empty. If this is a code repo, ask the user whether to mine it with palace_mine (mining implicitly initialises it)"
        }
        ProjectWingStatus::Unknown {
            has_palace_yaml, ..
        } => {
            if *has_palace_yaml {
                "not mined. Ask the user whether to mine this repo with palace_mine (mining implicitly initialises it)"
            } else {
                "unknown. Mining is for code repos only: if this is a repo, ask the user to mine it with palace_mine (which implicitly initialises it); if it is a non-repo topic or chat, offer to create a topic wing with palace_create_wing"
            }
        }
    };

    let mut value = serde_json::to_value(&status).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("project_path".to_string(), json!(project_path));
        obj.insert("recommendation".to_string(), json!(recommendation));
    }
    value
}

/// Mine a project directory into the palace on demand. Opens its own
/// connection because the shared MCP connection is immutable and the miner
/// needs a mutable handle. Auto-initialises `palace.yaml` for first-time repos.
///
/// `on_progress`, when given, is forwarded to `miner::mine` so long-running
/// mines can report visible progress instead of giving zero feedback for the
/// whole call (see `mine_with_progress`, used by the stdio server's
/// `notifications/progress` bridge).
fn tool_mine(
    config: &PalaceConfig,
    args: &Value,
    on_progress: Option<&mut dyn FnMut(crate::miner::MinePhase, usize, usize)>,
) -> Value {
    let project_path = match str_arg(args, "project_path") {
        Some(p) => p,
        None => return json!({"success": false, "error": "project_path is required"}),
    };
    let dir = std::path::Path::new(&project_path);
    if !dir.is_dir() {
        return json!({"success": false, "error": format!("not a directory: {project_path}")});
    }
    let wing = str_arg(args, "wing");
    let limit = int_arg(args, "limit").unwrap_or(0).max(0) as usize;
    let dry_run = bool_arg(args, "dry_run");

    // Auto-init palace.yaml for first-time projects so they can be mined without
    // a separate `palace init` step. Skipped on dry runs (which must not write).
    if !dir.join("palace.yaml").exists() && !dry_run {
        let rooms = crate::room_detector::detect_rooms_from_folders(dir, config.profile());
        let project_name = wing
            .clone()
            .unwrap_or_else(|| crate::miner::wing_slug_from_dir(dir));
        if let Err(e) = crate::room_detector::save_config(dir, &project_name, &rooms) {
            return json!({"success": false, "error": format!("auto-init failed: {e}")});
        }
    }

    let mut conn = match crate::db::open(&config.palace_db_path()) {
        Ok(c) => c,
        Err(e) => return json!({"success": false, "error": e.to_string()}),
    };

    match crate::miner::mine(
        &mut conn,
        dir,
        wing.as_deref(),
        "palace-mcp",
        limit,
        dry_run,
        true,
        &[],
        true,
        on_progress,
    ) {
        Ok(summary) => {
            let status = crate::miner::project_wing_status(&conn, dir)
                .ok()
                .and_then(|s| serde_json::to_value(s).ok());
            json!({
                "success": true,
                "project_path": project_path,
                "dry_run": dry_run,
                "status": status,
                "summary": summary,
            })
        }
        Err(e) => json!({"success": false, "error": e.to_string()}),
    }
}

/// Mine a project with progress reporting.
///
/// Additive alongside `dispatch_tool`'s plain `palace_mine` path (which keeps
/// working exactly as before, with no progress callback, for any caller that
/// doesn't need it): this is the entry point the stdio server uses to bridge
/// `miner::mine`'s per-file progress into MCP `notifications/progress`
/// messages when the client asked for them via `_meta.progressToken`.
pub fn mine_with_progress(
    config: &PalaceConfig,
    args: &Value,
    on_progress: &mut dyn FnMut(crate::miner::MinePhase, usize, usize),
) -> Value {
    tool_mine(config, args, Some(on_progress))
}

/// Build a `notifications/progress` JSON-RPC notification. Per the MCP spec,
/// notifications carry no `id` and expect no response; `message` is an
/// optional spec field we use to carry which phase (walking, hashing,
/// chunking, embedding, writing, pruning, or loading_model) this update is
/// from, since without it every phase's `progress`/`total` pair looks the
/// same to the client.
fn progress_notification(
    token: &Value,
    phase: crate::miner::MinePhase,
    progress: usize,
    total: usize,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {
            "progressToken": token,
            "progress": progress,
            "total": total,
            "message": phase.label(),
        }
    })
}

fn tool_list_rooms(conn: &Connection, args: &Value) -> Value {
    let wing = str_arg(args, "wing");
    let rooms = room_counts(conn, wing.as_deref()).unwrap_or_default();
    json!({"wing": wing.unwrap_or_else(|| "all".to_string()), "rooms": rooms})
}

fn tool_get_taxonomy(conn: &Connection) -> Value {
    json!({"taxonomy": taxonomy(conn).unwrap_or_default()})
}

fn tool_search(conn: &Connection, args: &Value) -> Value {
    let query = match str_arg(args, "query") {
        Some(q) => q,
        None => return json!({"error": "query is required"}),
    };
    let limit = int_arg(args, "limit").unwrap_or(5) as usize;
    let wing = str_arg(args, "wing");
    let room = str_arg(args, "room");
    let options = SearchOptions {
        rerank: bool_arg(args, "rerank"),
        // On unless the caller turns it off.
        context: args.get("context").is_none() || bool_arg(args, "context"),
    };
    let (mut response, timing) = crate::searcher::search_memories_timed(
        conn,
        &query,
        wing.as_deref(),
        room.as_deref(),
        limit,
        options,
    );
    if response.get("error").is_none() {
        let facts = matching_facts(conn, response["sanitized_query"].as_str().unwrap_or(&query));
        if !facts.is_empty() {
            response["facts"] = facts.into();
        }
        match crate::slow_search::note(conn, &timing, jiff::Timestamp::now()) {
            Ok(Some(hint)) => response["slow_search"] = hint,
            Ok(None) => {}
            Err(err) => warn!(error = %err, "Palace MCP: failed to record a slow search"),
        }
    }
    response
}

/// Current facts about the query. They belong to no wing, so the search's wing
/// and room filters don't apply to them.
fn matching_facts(conn: &Connection, query: &str) -> Vec<Value> {
    match kg::search_current(conn, query, crate::searcher::MAX_FACTS) {
        Ok(facts) => facts
            .into_iter()
            .map(|fact| {
                json!({
                    "subject": fact.subject,
                    "predicate": fact.predicate,
                    "object": fact.object,
                    "valid_from": fact.valid_from,
                })
            })
            .collect(),
        Err(err) => {
            warn!(error = %err, "Palace MCP: failed to search facts");
            Vec::new()
        }
    }
}

fn tool_check_duplicate(conn: &Connection, args: &Value) -> Value {
    let content = match str_arg(args, "content") {
        Some(c) => c,
        None => return json!({"error": "content is required"}),
    };
    let threshold = float_arg(args, "threshold").unwrap_or(0.9);
    match check_duplicate(conn, &content, threshold) {
        Ok(matches) => {
            let is_dup = !matches.is_empty();
            let matches_json: Vec<Value> = matches
                .iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "wing": m.wing,
                        "room": m.room,
                        "similarity": m.similarity,
                        "content": if m.text.len() > 200 { format!("{}...", &m.text[..200]) } else { m.text.clone() },
                    })
                })
                .collect();
            json!({"is_duplicate": is_dup, "matches": matches_json})
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_add_drawer(conn: &Connection, args: &Value) -> Value {
    let wing = match str_arg(args, "wing") {
        Some(w) => w,
        None => return json!({"success": false, "error": "wing is required"}),
    };
    let room = match str_arg(args, "room") {
        Some(r) => r,
        None => return json!({"success": false, "error": "room is required"}),
    };
    let content = match str_arg(args, "content") {
        Some(c) => c,
        None => return json!({"success": false, "error": "content is required"}),
    };
    let wing = match crate::wings::resolve_wing(conn, &wing) {
        Ok(wing) => wing,
        Err(e) => return json!({"success": false, "error": e.to_string()}),
    };
    let source_file = str_arg(args, "source_file").unwrap_or_default();
    let added_by = str_arg(args, "added_by").unwrap_or_else(|| "mcp".to_string());

    // Duplicate check
    match check_duplicate(conn, &content, 0.9) {
        Ok(dups) if !dups.is_empty() => {
            let matches_json: Vec<Value> = dups
                .iter()
                .map(|m| json!({"id": m.id, "wing": m.wing, "room": m.room, "similarity": m.similarity}))
                .collect();
            return json!({"success": false, "reason": "duplicate", "matches": matches_json});
        }
        _ => {}
    }

    let now = crate::clock::now_rfc3339();
    let drawer_id = {
        let hash = blake3::hash(
            format!("{wing}/{room}/{}/{now}", &content[..100.min(content.len())]).as_bytes(),
        );
        format!("drawer_{wing}_{room}_{}", &hash.to_hex()[..16])
    };

    let embedding = crate::embedder::embed_document(&content).ok();
    match add_drawer_with_id(
        conn,
        &drawer_id,
        &wing,
        &room,
        &content,
        embedding.as_deref(),
        &source_file,
        &added_by,
        None,
    ) {
        Ok(true) => {
            let _ = crate::store::ensure_wing_registered(conn, &wing);
            json!({"success": true, "drawer_id": drawer_id, "wing": wing, "room": room})
        }
        Ok(false) => json!({"success": false, "reason": "already exists"}),
        Err(e) => json!({"success": false, "error": e.to_string()}),
    }
}

fn tool_delete_drawer_tool(conn: &Connection, args: &Value) -> Value {
    let id = match str_arg(args, "drawer_id") {
        Some(id) => id,
        None => return json!({"success": false, "error": "drawer_id is required"}),
    };
    match get_drawer(conn, &id) {
        Ok(None) => json!({"success": false, "error": format!("Drawer not found: {id}")}),
        Ok(Some(_)) => match delete_drawer(conn, &id) {
            Ok(true) => json!({"success": true, "drawer_id": id}),
            Ok(false) => json!({"success": false, "error": "delete failed"}),
            Err(e) => json!({"success": false, "error": e.to_string()}),
        },
        Err(e) => json!({"success": false, "error": e.to_string()}),
    }
}

fn tool_kg_query(conn: &Connection, args: &Value) -> Value {
    let entity = match str_arg(args, "entity") {
        Some(e) => e,
        None => return json!({"error": "entity is required"}),
    };
    let as_of = str_arg(args, "as_of");
    let direction = str_arg(args, "direction").unwrap_or_else(|| "both".to_string());
    match kg::query_entity(conn, &entity, as_of.as_deref(), &direction) {
        Ok(facts) => {
            json!({"entity": entity, "as_of": as_of, "facts": facts, "count": facts.len()})
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_kg_add(conn: &Connection, args: &Value) -> Value {
    let subject = match str_arg(args, "subject") {
        Some(s) => s,
        None => return json!({"error": "subject is required"}),
    };
    let predicate = match str_arg(args, "predicate") {
        Some(p) => p,
        None => return json!({"error": "predicate is required"}),
    };
    let object = match str_arg(args, "object") {
        Some(o) => o,
        None => return json!({"error": "object is required"}),
    };
    let valid_from = str_arg(args, "valid_from");
    let source_closet = str_arg(args, "source_closet");

    match kg::add_triple(
        conn,
        &subject,
        &predicate,
        &object,
        valid_from.as_deref(),
        None,
        1.0,
        source_closet.as_deref(),
        None,
    ) {
        Ok(id) => json!({
            "success": true,
            "triple_id": id,
            "fact": format!("{subject} → {predicate} → {object}"),
        }),
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_kg_invalidate(conn: &Connection, args: &Value) -> Value {
    let subject = match str_arg(args, "subject") {
        Some(s) => s,
        None => return json!({"error": "subject is required"}),
    };
    let predicate = match str_arg(args, "predicate") {
        Some(p) => p,
        None => return json!({"error": "predicate is required"}),
    };
    let object = match str_arg(args, "object") {
        Some(o) => o,
        None => return json!({"error": "object is required"}),
    };
    let ended = str_arg(args, "ended");
    match kg::invalidate(conn, &subject, &predicate, &object, ended.as_deref()) {
        Ok(()) => json!({
            "success": true,
            "fact": format!("{subject} → {predicate} → {object}"),
            "ended": ended.unwrap_or_else(|| "today".to_string()),
        }),
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_kg_timeline(conn: &Connection, args: &Value) -> Value {
    let entity = str_arg(args, "entity");
    match kg::timeline(conn, entity.as_deref()) {
        Ok(t) => {
            json!({"entity": entity.unwrap_or_else(|| "all".to_string()), "timeline": t, "count": t.len()})
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_kg_stats(conn: &Connection) -> Value {
    match kg::stats(conn) {
        Ok(s) => {
            serde_json::to_value(s).unwrap_or_else(|_| json!({"error": "serialization failed"}))
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_seed_adoption_facts(conn: &Connection, args: &Value) -> Value {
    let project = str_arg(args, "project").unwrap_or_else(|| "current project".to_string());
    match kg::seed_agent_adoption_facts(conn, &project) {
        Ok(report) => json!({
            "success": true,
            "project": project,
            "inserted": report.inserted,
            "unchanged": report.unchanged,
            "invalidated": report.invalidated,
        }),
        Err(err) => json!({"success": false, "error": err.to_string()}),
    }
}

fn tool_traverse(conn: &Connection, args: &Value) -> Value {
    let start_room = match str_arg(args, "start_room") {
        Some(r) => r,
        None => return json!({"error": "start_room is required"}),
    };
    let max_hops = int_arg(args, "max_hops").unwrap_or(2) as usize;
    palace_graph::traverse(conn, &start_room, max_hops)
        .unwrap_or_else(|e| json!({"error": e.to_string()}))
}

fn tool_find_tunnels(conn: &Connection, args: &Value) -> Value {
    let wing_a = str_arg(args, "wing_a");
    let wing_b = str_arg(args, "wing_b");
    match palace_graph::find_tunnels(conn, wing_a.as_deref(), wing_b.as_deref()) {
        Ok(t) => serde_json::to_value(t).unwrap_or_else(|_| json!([])),
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_graph_stats(conn: &Connection) -> Value {
    match palace_graph::graph_stats(conn) {
        Ok(s) => serde_json::to_value(s).unwrap_or_else(|_| json!({"error": "serialization"})),
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_create_tunnel(conn: &Connection, args: &Value) -> Value {
    let wing_a = match str_arg(args, "wing_a") {
        Some(value) => value,
        None => return json!({"error": "wing_a is required"}),
    };
    let room_a = match str_arg(args, "room_a") {
        Some(value) => value,
        None => return json!({"error": "room_a is required"}),
    };
    let wing_b = match str_arg(args, "wing_b") {
        Some(value) => value,
        None => return json!({"error": "wing_b is required"}),
    };
    let room_b = match str_arg(args, "room_b") {
        Some(value) => value,
        None => return json!({"error": "room_b is required"}),
    };
    let kind = str_arg(args, "kind").unwrap_or_else(|| "explicit".to_string());
    match palace_graph::create_tunnel(conn, &wing_a, &room_a, &wing_b, &room_b, &kind) {
        Ok(id) => json!({"success": true, "tunnel_id": id}),
        Err(err) => json!({"success": false, "error": err.to_string()}),
    }
}

fn tool_list_tunnels(conn: &Connection, args: &Value) -> Value {
    let wing = str_arg(args, "wing");
    let kind = str_arg(args, "kind");
    match palace_graph::list_tunnels(conn, wing.as_deref(), kind.as_deref()) {
        Ok(tunnels) => json!({"tunnels": tunnels, "count": tunnels.len()}),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn tool_delete_tunnel(conn: &Connection, args: &Value) -> Value {
    let id = match str_arg(args, "tunnel_id") {
        Some(value) => value,
        None => return json!({"success": false, "error": "tunnel_id is required"}),
    };
    match palace_graph::delete_tunnel(conn, &id) {
        Ok(deleted) => json!({"success": deleted, "tunnel_id": id}),
        Err(err) => json!({"success": false, "error": err.to_string()}),
    }
}

fn tool_follow_tunnels(conn: &Connection, args: &Value) -> Value {
    let wing = match str_arg(args, "wing") {
        Some(value) => value,
        None => return json!({"error": "wing is required"}),
    };
    let room = match str_arg(args, "room") {
        Some(value) => value,
        None => return json!({"error": "room is required"}),
    };
    match palace_graph::follow_tunnels(conn, &wing, &room) {
        Ok(tunnels) => json!({"tunnels": tunnels, "count": tunnels.len()}),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn tool_get_drawer(conn: &Connection, args: &Value) -> Value {
    let id = match str_arg(args, "drawer_id") {
        Some(value) => value,
        None => return json!({"error": "drawer_id is required"}),
    };
    match get_drawer(conn, &id) {
        Ok(Some(drawer)) => json!({"drawer": drawer}),
        Ok(None) => json!({"error": format!("Drawer not found: {id}")}),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn tool_list_drawers(conn: &Connection, args: &Value) -> Value {
    let filter = DrawerFilter {
        wing: str_arg(args, "wing"),
        room: str_arg(args, "room"),
    };
    let limit = int_arg(args, "limit").unwrap_or(50) as usize;
    let drawers = match list_drawers(conn, &filter, limit) {
        Ok(drawers) => drawers,
        Err(err) => return json!({"error": err.to_string()}),
    };
    if bool_arg(args, "verbose") {
        return json!({"drawers": drawers, "count": drawers.len()});
    }
    let compact: Vec<Value> = drawers
        .iter()
        .map(|d| {
            json!({
                "id": d.id,
                "wing": d.wing,
                "room": d.room,
                "content": d.content,
                "source_file": d.source_file,
                "added_by": d.added_by,
                "filed_at": d.filed_at,
                "importance": d.importance,
            })
        })
        .collect();
    json!({
        "drawers": compact,
        "count": compact.len(),
        "more": "Pass verbose=true for hall, chunk_index, created_at, metadata and detected entities.",
    })
}

fn tool_update_drawer(conn: &Connection, args: &Value) -> Value {
    let id = match str_arg(args, "drawer_id") {
        Some(value) => value,
        None => return json!({"success": false, "error": "drawer_id is required"}),
    };
    let content = match str_arg(args, "content") {
        Some(value) => value,
        None => return json!({"success": false, "error": "content is required"}),
    };
    match update_drawer_content(conn, &id, &content) {
        Ok(updated) => json!({"success": updated, "drawer_id": id}),
        Err(err) => json!({"success": false, "error": err.to_string()}),
    }
}

/// Canonical diary wing name for an agent (uses `wing_diary__` prefix to avoid
/// collisions with project wings that happen to start with `wing_`).
pub(crate) fn diary_wing(agent_name: &str) -> String {
    format!(
        "wing_diary__{}",
        agent_name.to_lowercase().replace(' ', "_")
    )
}

fn tool_list_agents(conn: &Connection) -> Value {
    match wing_counts(conn) {
        Ok(wings) => {
            let agents: Vec<_> = wings
                .keys()
                .filter(|wing| wing.starts_with("wing_diary__"))
                .map(|wing| wing.trim_start_matches("wing_diary__").to_string())
                .collect();
            json!({"agents": agents})
        }
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn tool_diary_write(conn: &Connection, args: &Value) -> Value {
    let agent_name = match str_arg(args, "agent_name") {
        Some(n) => n,
        None => return json!({"success": false, "error": "agent_name is required"}),
    };
    let entry = match str_arg(args, "entry") {
        Some(e) => e,
        None => return json!({"success": false, "error": "entry is required"}),
    };
    let topic = str_arg(args, "topic").unwrap_or_else(|| "general".to_string());
    let session_id = str_arg(args, "session_id").unwrap_or_default();
    let project_path = str_arg(args, "project_path").unwrap_or_default();
    let tags: Vec<String> = args
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let wing = diary_wing(&agent_name);
    let room = "diary".to_string();
    let now = jiff::Timestamp::now();
    let timestamp = crate::clock::rfc3339(now);
    let date = now.strftime("%Y-%m-%d").to_string();

    // Semantic dedup scoped to this agent's diary: skip near-identical entries
    // (e.g. the same session summary written twice) so the diary grows with new
    // information rather than repetition. Scoped per agent so a different agent
    // recording the same observation keeps its own continuity record.
    let dedup_filter = crate::store::DrawerFilter {
        wing: Some(wing.clone()),
        room: Some(room.clone()),
    };
    match crate::store::check_duplicate_filtered(conn, &entry, 0.95, &dedup_filter) {
        Ok(dups) if !dups.is_empty() => {
            let matches_json: Vec<Value> = dups
                .iter()
                .map(|m| json!({"id": m.id, "similarity": m.similarity}))
                .collect();
            return json!({
                "success": false,
                "reason": "duplicate",
                "matches": matches_json,
            });
        }
        _ => {}
    }

    let entry_prefix = &entry[..50.min(entry.len())];
    let id = diary_id(&wing, &timestamp, entry_prefix);

    let extra = json!({
        "hall": "hall_diary",
        "topic": topic,
        "type": "diary_entry",
        "agent": agent_name,
        "date": date,
        "session_id": session_id,
        "project_path": project_path,
        "tags": tags,
    });

    let embedding = crate::embedder::embed_document(&entry).ok();
    match add_drawer_with_id(
        conn,
        &id,
        &wing,
        &room,
        &entry,
        embedding.as_deref(),
        "",
        &agent_name,
        Some(&extra),
    ) {
        Ok(true) => json!({
            "success": true,
            "entry_id": id,
            "agent": agent_name,
            "topic": topic,
            "timestamp": timestamp,
        }),
        Ok(false) => json!({"success": false, "reason": "already exists"}),
        Err(e) => json!({"success": false, "error": e.to_string()}),
    }
}

fn tool_diary_read(conn: &Connection, args: &Value) -> Value {
    let agent_name = match str_arg(args, "agent_name") {
        Some(n) => n,
        None => return json!({"error": "agent_name is required"}),
    };
    let last_n = int_arg(args, "last_n").unwrap_or(10) as usize;

    let wing = diary_wing(&agent_name);

    let filter = crate::store::DrawerFilter {
        wing: Some(wing.clone()),
        room: Some("diary".to_string()),
    };

    match crate::store::list_drawers(conn, &filter, 10000) {
        Ok(mut drawers) => {
            drawers.sort_by(|a, b| b.filed_at.cmp(&a.filed_at));
            let total = drawers.len();
            drawers.truncate(last_n);

            let entries: Vec<Value> = drawers
                .iter()
                .map(|d| {
                    let date = d
                        .metadata
                        .get("date")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let topic = d
                        .metadata
                        .get("topic")
                        .and_then(|v| v.as_str())
                        .unwrap_or("general")
                        .to_string();
                    let session_id = d
                        .metadata
                        .get("session_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let project_path = d
                        .metadata
                        .get("project_path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let tags = d.metadata.get("tags").cloned().unwrap_or_else(|| json!([]));
                    json!({
                        "date": date,
                        "timestamp": d.filed_at,
                        "topic": topic,
                        "content": d.content,
                        "session_id": session_id,
                        "project_path": project_path,
                        "tags": tags,
                    })
                })
                .collect();

            if entries.is_empty() {
                json!({"agent": agent_name, "entries": [], "message": "No diary entries yet."})
            } else {
                json!({"agent": agent_name, "entries": entries, "total": total, "showing": entries.len()})
            }
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn tool_diary_search(conn: &Connection, args: &Value) -> Value {
    let agent_name = match str_arg(args, "agent_name") {
        Some(n) => n,
        None => return json!({"error": "agent_name is required"}),
    };
    let query = match str_arg(args, "query") {
        Some(q) => q,
        None => return json!({"error": "query is required"}),
    };
    let limit = int_arg(args, "limit").unwrap_or(5) as usize;
    let tag_filter = str_arg(args, "tag");
    // Cross-agent recall: when `all_agents` is set, search every agent's diary
    // (room = "diary" across all `wing_diary__*` wings) instead of just the
    // caller's own wing. This is what lets a different agent the next day pick
    // up an investigation recorded by another agent.
    let all_agents = bool_arg(args, "all_agents");
    let project_path = str_arg(args, "project_path");

    let wing = if all_agents {
        None
    } else {
        Some(diary_wing(&agent_name))
    };
    let room = Some("diary".to_string());

    let _ = tag_filter; // tag filtering is on the roadmap; search is already wing/room scoped
                        // When filtering by project we over-fetch, then post-filter on the
                        // `project_path` stored in each drawer's metadata.
    let fetch_limit = if project_path.is_some() {
        limit.saturating_mul(4).max(limit)
    } else {
        limit
    };
    let results = crate::searcher::search_memories(
        conn,
        &query,
        wing.as_deref(),
        room.as_deref(),
        fetch_limit,
    );
    if let Some(hits) = results.get("results").and_then(|v| v.as_array()) {
        let mut hits = hits.clone();
        if let Some(project) = project_path.as_deref() {
            hits.retain(|hit| {
                hit_project_path(conn, hit)
                    .is_some_and(|stored| same_project_path(&stored, project))
            });
        }
        hits.truncate(limit);
        json!({
            "agent": agent_name,
            "all_agents": all_agents,
            "query": query,
            "results": hits,
        })
    } else {
        results
    }
}

/// Look up the `project_path` recorded in the metadata of the drawer behind a
/// search hit. Used to scope cross-agent recall to a single project.
fn hit_project_path(conn: &Connection, hit: &Value) -> Option<String> {
    let id = hit.get("id").and_then(|v| v.as_str())?;
    let drawer = get_drawer(conn, id).ok().flatten()?;
    drawer
        .metadata
        .get("project_path")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// Whether two recorded project paths name the same folder. Agents record
/// paths in different shapes (`D:\Dev\x`, `D:/Dev/x/`, and the hooks'
/// canonical `\\?\D:\Dev\x` on Windows), so compare a normalised form:
/// no verbatim prefix, forward slashes, no trailing slash, and on Windows
/// case-insensitive.
pub(crate) fn same_project_path(a: &str, b: &str) -> bool {
    fn key(path: &str) -> String {
        let path = path.trim();
        let path = path
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .unwrap_or_else(|| path.strip_prefix(r"\\?\").unwrap_or(path).to_string());
        let path = path.replace('\\', "/");
        let path = path.trim_end_matches('/');
        if cfg!(windows) {
            path.to_lowercase()
        } else {
            path.to_string()
        }
    }
    key(a) == key(b)
}

/// Gather recent diary drawers, newest first.
///
/// `wing = None` searches every agent's diary (cross-agent). When `project` is
/// set, only entries for that project are returned.
pub(crate) fn recent_diary_drawers(
    conn: &Connection,
    wing: Option<&str>,
    project: Option<&str>,
    within_hours: i64,
    take: usize,
) -> Vec<crate::store::Drawer> {
    let filter = crate::store::DrawerFilter {
        wing: wing.map(String::from),
        room: Some("diary".to_string()),
    };
    let cutoff = crate::clock::ago_rfc3339(crate::clock::hours(within_hours));
    let mut drawers = crate::store::list_drawers(conn, &filter, 10000).unwrap_or_default();
    drawers.sort_by(|a, b| b.filed_at.cmp(&a.filed_at));
    drawers
        .into_iter()
        .filter(|d| d.filed_at >= cutoff)
        .filter(|d| {
            project.is_none_or(|p| {
                d.metadata
                    .get("project_path")
                    .and_then(|v| v.as_str())
                    .is_some_and(|stored| same_project_path(stored, p))
            })
        })
        .take(take)
        .collect()
}

fn tool_session_context(conn: &Connection, config: &PalaceConfig, args: &Value) -> Value {
    let mut response = session_context(conn, args);
    if let (Some(notice), Some(object)) = (embedding_notice(conn, config), response.as_object_mut())
    {
        object.insert("embedding_notice".into(), json!(notice));
    }
    if response.get("error").is_none() {
        if let (Ok(Some(hint)), Some(object)) = (
            crate::feedback::take_due_prompt(conn, config.profile(), jiff::Timestamp::now()),
            response.as_object_mut(),
        ) {
            object.insert("feedback".into(), hint);
        }
    }
    response
}

/// One line about a pending or running embedding migration, for status and
/// session context. `None` when the configured model is the active one.
fn embedding_notice(conn: &Connection, config: &PalaceConfig) -> Option<String> {
    let wanted = config.embedding_model();
    let status = crate::embedding_migration::status(conn, wanted.as_deref()).ok()?;
    if let (Some(target), Some(coverage)) = (&status.target, &status.coverage) {
        return Some(format!(
            "migrating embeddings {} -> {target}: {:.0}% built; search uses {} until cutover",
            status.active,
            coverage.percent(),
            status.active
        ));
    }
    status.migration_pending.then(|| {
        format!(
            "migration pending: config wants embedding model {} but this palace uses {}; \
             it switches only when the user runs `palace embeddings migrate {0}`",
            status.wanted.as_deref().unwrap_or_default(),
            status.active
        )
    })
}

fn session_context(conn: &Connection, args: &Value) -> Value {
    let agent_name = match str_arg(args, "agent_name") {
        Some(n) => n,
        None => return json!({"error": "agent_name is required"}),
    };
    let project_path = str_arg(args, "project_path");

    let wing = diary_wing(&agent_name);

    // 1. Prefer the calling agent's own recent diary (last 24h).
    let mut cross_agent = false;
    let mut recent = recent_diary_drawers(conn, Some(&wing), project_path.as_deref(), 24, 3);

    // 2. Fall back to any other agent's recent work (wider 7-day window) so a
    //    different agent the next day still benefits from prior investigations.
    if recent.is_empty() {
        recent = recent_diary_drawers(conn, None, project_path.as_deref(), 24 * 7, 3);
        cross_agent = !recent.is_empty();
    }

    {
        if recent.is_empty() {
            return json!({
                "agent": agent_name,
                "has_recent_session": false,
                "context": null,
            });
        }

        let project = recent
            .first()
            .and_then(|d| d.metadata.get("project_path"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let entries: Vec<Value> = recent
            .iter()
            .map(|d| {
                let topic = d
                    .metadata
                    .get("topic")
                    .and_then(|v| v.as_str())
                    .unwrap_or("general");
                let session_id = d
                    .metadata
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let project_path = d
                    .metadata
                    .get("project_path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let tags = d.metadata.get("tags").cloned().unwrap_or_else(|| json!([]));
                json!({
                    "topic": topic,
                    "timestamp": d.filed_at,
                    "session_id": session_id,
                    "project_path": project_path,
                    "tags": tags,
                    "text": compact_text(&d.content, 240),
                })
            })
            .collect();
        let summary = entries
            .iter()
            .map(|entry| {
                format!(
                    "[{}] {}",
                    entry
                        .get("topic")
                        .and_then(|v| v.as_str())
                        .unwrap_or("general"),
                    entry.get("text").and_then(|v| v.as_str()).unwrap_or("")
                )
            })
            .collect::<Vec<_>>();

        json!({
            "agent": agent_name,
            "has_recent_session": true,
            "cross_agent": cross_agent,
            "last_active_project": project,
            "recent_entries": entries,
            "context": format!(
                "{}({}): {}",
                if cross_agent { "Recent work by another agent " } else { "Last session " },
                recent.first().map(|d| d.filed_at.as_str()).unwrap_or("unknown"),
                summary.join(" | ")
            ),
        })
    }
}

// ── Phase-4 tools ─────────────────────────────────────────────────────────

/// Store a fact with high importance — a high-level "palace remember X" shortcut.
fn tool_remember(conn: &Connection, args: &Value) -> Value {
    let text = match args.get("text").and_then(|v| v.as_str()) {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => return json!({"error": "text is required"}),
    };
    let wing = args
        .get("wing")
        .and_then(|v| v.as_str())
        .unwrap_or("general");
    let wing = match crate::wings::resolve_wing(conn, wing) {
        Ok(wing) => wing,
        Err(e) => return json!({"error": e.to_string()}),
    };
    let room = args
        .get("room")
        .and_then(|v| v.as_str())
        .unwrap_or("general")
        .to_string();

    // Semantic dedup: a remembered fact filed under a different wing/room would
    // otherwise slip past the deterministic-ID guard and create a duplicate.
    match check_duplicate(conn, &text, 0.9) {
        Ok(dups) if !dups.is_empty() => {
            let matches_json: Vec<Value> = dups
                .iter()
                .map(|m| json!({"id": m.id, "wing": m.wing, "room": m.room, "similarity": m.similarity}))
                .collect();
            return json!({
                "success": true,
                "inserted": false,
                "reason": "duplicate",
                "matches": matches_json,
            });
        }
        _ => {}
    }

    let embedding = crate::embedder::embed_document(&text).ok();
    let emb_ref = embedding.as_deref();

    // `add_drawer`'s id is derived from (wing, room, source_file, chunk_index),
    // not content — a fixed source_file here would collide every remembered
    // fact in the same wing/room onto one id and silently drop the rest via
    // INSERT OR IGNORE. Hash the text into source_file so distinct facts get
    // distinct ids while identical text still naturally dedups.
    let source_file = format!("palace_remember/{}", blake3::hash(text.as_bytes()).to_hex());

    match crate::store::add_drawer(
        conn,
        &wing,
        &room,
        &text,
        emb_ref,
        &source_file,
        0,
        "mcp",
        5.0,
    ) {
        Ok((inserted, id)) => {
            let _ = crate::store::ensure_wing_registered(conn, &wing);
            json!({
                "success": true,
                "inserted": inserted,
                "id": id,
                "wing": wing,
                "room": room,
            })
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Delete a drawer by ID — the counterpart to `palace_remember`.
fn tool_forget(conn: &Connection, args: &Value) -> Value {
    let id = match args.get("id").and_then(|v| v.as_str()) {
        Some(id) if !id.trim().is_empty() => id.trim().to_string(),
        _ => return json!({"error": "id is required"}),
    };
    match delete_drawer(conn, &id) {
        Ok(true) => json!({"success": true, "deleted_id": id}),
        Ok(false) => json!({"success": false, "error": "drawer not found", "id": id}),
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Return full metadata about a stored drawer — useful for explaining why a
/// memory exists, who filed it, when, and from which source.
fn tool_explain(conn: &Connection, args: &Value) -> Value {
    let id = match args.get("id").and_then(|v| v.as_str()) {
        Some(id) if !id.trim().is_empty() => id.trim().to_string(),
        _ => return json!({"error": "id is required"}),
    };
    match get_drawer(conn, &id) {
        Ok(Some(d)) => json!({
            "id": d.id,
            "wing": d.wing,
            "room": d.room,
            "content": d.content,
            "source_file": d.source_file,
            "chunk_index": d.chunk_index,
            "added_by": d.added_by,
            "filed_at": d.filed_at,
            "created_at": d.created_at,
            "importance": d.importance,
            "hall": d.hall,
            "metadata": d.metadata,
            "entity_metadata": d.entity_metadata,
        }),
        Ok(None) => json!({"error": "drawer not found", "id": id}),
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Dedicated preference query — surfaces convention/preference drawers even
/// when BM25 has no keyword overlap with the query.
fn tool_preference_search(conn: &Connection, args: &Value) -> Value {
    let query = match args.get("query").and_then(|v| v.as_str()) {
        Some(q) if !q.trim().is_empty() => q.trim().to_string(),
        _ => return json!({"error": "query is required"}),
    };
    let limit = int_arg(args, "limit").unwrap_or(10) as usize;
    let filter = DrawerFilter {
        wing: args.get("wing").and_then(|v| v.as_str()).map(String::from),
        room: args.get("room").and_then(|v| v.as_str()).map(String::from),
    };

    let embedding = match crate::embedder::embed_query(&query) {
        Ok(e) => e,
        Err(e) => return json!({"error": format!("embedding error: {e}")}),
    };

    match preference_search_filtered(conn, &embedding, &filter, limit) {
        Ok(results) => {
            let hits: Vec<_> = results
                .iter()
                .map(|r| {
                    json!({
                        "id": r.id,
                        "text": r.text,
                        "wing": r.wing,
                        "room": r.room,
                        "source_file": r.source_file,
                        "filed_at": r.filed_at,
                        "similarity": r.similarity,
                    })
                })
                .collect();
            json!({
                "query": query,
                "filters": {"wing": filter.wing, "room": filter.room},
                "results": hits,
            })
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Export all drawers as a portable JSON snapshot (embeddings excluded).
fn tool_export(conn: &Connection) -> Value {
    match crate::export::export_drawers(conn) {
        Ok(doc) => match serde_json::to_value(&doc) {
            Ok(v) => v,
            Err(e) => json!({"error": e.to_string()}),
        },
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Import drawers from a JSON export snapshot produced by `palace_export`.
fn tool_import(conn: &Connection, args: &Value) -> Value {
    let export_json = match str_arg(args, "export_json") {
        Some(s) => s,
        None => return json!({"error": "missing required argument: export_json"}),
    };
    let doc: crate::export::ExportDoc = match serde_json::from_str(&export_json) {
        Ok(d) => d,
        Err(e) => return json!({"error": format!("invalid export JSON: {e}")}),
    };
    let total = doc.drawers.len();
    match crate::export::import_drawers(conn, &doc) {
        Ok(inserted) => json!({
            "inserted": inserted,
            "skipped": total - inserted,
            "total": total,
        }),
        Err(e) => json!({"error": e.to_string()}),
    }
}

/// Re-embed all drawers using the current embedding model.
///
/// Useful after upgrading the embedding model. Each drawer's text is
/// re-embedded and the stored embedding is overwritten in-place.
fn tool_upgrade_embeddings(conn: &Connection, args: &Value) -> Value {
    let refresh_preferences = bool_arg(args, "refresh_preferences");
    let ids_and_content: Vec<(String, String)> =
        match conn.prepare("SELECT id, content FROM drawers ORDER BY rowid") {
            Ok(mut stmt) => match stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?))) {
                Ok(rows) => {
                    let collected: Vec<(String, String)> = rows.filter_map(|r| r.ok()).collect();
                    collected
                }
                Err(e) => return json!({"error": e.to_string()}),
            },
            Err(e) => return json!({"error": e.to_string()}),
        };

    let crate::store::ReembedReport { reembedded, errors } =
        match crate::store::reembed_drawers(conn, &ids_and_content) {
            Ok(report) => report,
            Err(e) => return json!({"error": e.to_string()}),
        };
    let preferences_refreshed = if refresh_preferences {
        match crate::store::refresh_preference_tags(conn, true) {
            Ok(count) => count,
            Err(e) => return json!({"error": e.to_string()}),
        }
    } else {
        0
    };
    json!({
        "reembedded": reembedded,
        "errors": errors,
        "total": ids_and_content.len(),
        "refresh_preferences": refresh_preferences,
        "preferences_refreshed": preferences_refreshed,
    })
}

/// Background migration started from MCP, so a second `migrate` call reports
/// progress instead of starting another worker.
static MIGRATION_WORKER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `palace_embeddings`: list models, estimate, migrate (in the background),
/// and inspect or finish a migration. Nothing here runs on its own: an agent
/// calls the changing actions only when the user asks for them.
fn tool_embeddings(conn: &Connection, config: &PalaceConfig, args: &Value) -> Value {
    use crate::embedding_migration as migration;
    let action = str_arg(args, "action").unwrap_or_else(|| "status".to_string());
    let model_arg = || -> Result<&'static crate::embedding_models::ModelSpec, Value> {
        let id = str_arg(args, "model").ok_or_else(|| json!({"error": "model is required"}))?;
        crate::embedding_models::find(&id).ok_or_else(|| {
            json!({"error": format!(
                "unknown model '{id}' (known: {})",
                crate::embedding_models::ids()
            )})
        })
    };
    let to_json =
        |result: Result<Value>| result.unwrap_or_else(|e| json!({"error": e.to_string()}));
    let wanted = config.embedding_model();
    if !matches!(action.as_str(), "list" | "status") {
        if let Err(e) = migration::ensure_local(config) {
            return json!({"error": e.to_string()});
        }
    }
    match action.as_str() {
        "list" => {
            let active = crate::embedder::active_model().id;
            let models: Vec<Value> = crate::embedding_models::MODELS
                .iter()
                .map(|spec| {
                    json!({
                        "id": spec.id,
                        "name": spec.name,
                        "precision": spec.precision,
                        "dim": spec.dim,
                        "download_bytes": spec.download_bytes,
                        "cached": crate::embedding_models::is_cached(spec),
                        "active": spec.id == active,
                        "experimental": spec.experimental,
                        "summary": spec.summary,
                    })
                })
                .collect();
            json!({"active": active, "models": models})
        }
        "status" => to_json(migration::status(conn, wanted.as_deref()).map(|status| {
            json!({
                "status": status,
                "worker_running": MIGRATION_WORKER.load(std::sync::atomic::Ordering::SeqCst),
            })
        })),
        "estimate" => match model_arg() {
            Ok(spec) => to_json(migration::estimate(conn, spec).map(|e| json!(e))),
            Err(e) => e,
        },
        "migrate" => {
            let spec = match model_arg() {
                Ok(spec) => spec,
                Err(e) => return e,
            };
            if let Err(e) = migration::start(conn, spec.id) {
                return json!({"error": e.to_string()});
            }
            if MIGRATION_WORKER.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return json!({"started": false, "target": spec.id, "note": "a migration worker is already running; check action=status"});
            }
            let db_path = config.palace_db_path();
            let budget = config.embedding_latency_budget_ms();
            let force = bool_arg(args, "force");
            std::thread::spawn(move || {
                let outcome = crate::db::open(&db_path)
                    .and_then(|conn| migration::run(&conn, budget, true, force, &mut |_| {}));
                match outcome {
                    Ok(report) => tracing::info!(
                        written = report.written,
                        passed = report.verify.passed,
                        switched = report.switched.is_some(),
                        "Palace: embedding migration finished"
                    ),
                    Err(err) => warn!(error = %err, "Palace: embedding migration failed"),
                }
                MIGRATION_WORKER.store(false, std::sync::atomic::Ordering::SeqCst);
            });
            json!({
                "started": true,
                "target": spec.id,
                "note": "Building vectors in the background; search keeps using the current model. \
                         The palace switches only if verify passes. Check progress with action=status.",
            })
        }
        "verify" => {
            let sample = int_arg(args, "sample")
                .map(|n| n.max(1) as usize)
                .unwrap_or(migration::VERIFY_SAMPLE);
            to_json(
                migration::verify(conn, sample, config.embedding_latency_budget_ms())
                    .map(|r| json!(r)),
            )
        }
        "cutover" => to_json(migration::cutover(conn, bool_arg(args, "force")).map(|r| json!(r))),
        "rollback" => to_json(migration::rollback(conn).map(|r| json!(r))),
        "cleanup" => to_json(migration::cleanup(conn).map(|r| json!(r))),
        "cancel" => to_json(migration::cancel(conn).map(|target| json!({"cancelled": target}))),
        other => json!({"error": format!(
            "unknown action '{other}' (list, status, estimate, migrate, verify, cutover, rollback, cleanup, cancel)"
        )}),
    }
}

/// Delete drawers that have not been accessed and were filed more than
/// `older_than_days` days ago.
fn tool_prune(conn: &Connection, args: &Value) -> Value {
    let older_than_days = match int_arg(args, "older_than_days") {
        Some(d) if d > 0 => d,
        Some(_) => return json!({"error": "older_than_days must be a positive integer"}),
        None => return json!({"error": "missing required argument: older_than_days"}),
    };
    match conn.execute(
        "DELETE FROM drawers WHERE datetime(filed_at) <= datetime('now', printf('-%d days', ?1))",
        rusqlite::params![older_than_days],
    ) {
        Ok(pruned) => {
            crate::db::clear_deleted_text(conn);
            json!({"pruned": pruned, "older_than_days": older_than_days})
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn count_corrupted_embeddings(conn: &Connection) -> i64 {
    let expected_bytes = (crate::embedder::active_model().dim * std::mem::size_of::<f32>()) as i64;
    conn.query_row(
        "SELECT COUNT(*) FROM drawers WHERE embedding IS NOT NULL AND length(embedding) != ?1",
        [expected_bytes],
        |row| row.get(0),
    )
    .unwrap_or(0)
}

fn embedding_model_cached() -> bool {
    crate::embedding_models::is_cached(crate::embedder::active_model())
}

fn find_conflicts(conn: &Connection, entity: Option<&str>) -> Result<Vec<Value>> {
    let entity_filter = entity.map(|name| name.to_lowercase().replace(' ', "_").replace('\'', ""));
    let mut stmt = conn.prepare(
        "SELECT t.id, s.name, t.predicate, o.name, t.valid_from, t.valid_to
         FROM triples t
         JOIN entities s ON t.subject = s.id
         JOIN entities o ON t.object = o.id
         WHERE (?1 IS NULL OR t.subject = ?1 OR t.object = ?1)
         ORDER BY s.name, t.predicate, t.valid_from",
    )?;
    let rows = stmt.query_map([entity_filter.as_deref()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;

    let mut grouped: std::collections::HashMap<(String, String), Vec<Value>> =
        std::collections::HashMap::new();
    for row in rows {
        let (id, subject, predicate, object, valid_from, valid_to) = row?;
        let current = valid_to.is_none();
        grouped
            .entry((subject.clone(), predicate.clone()))
            .or_default()
            .push(json!({
                "id": id,
                "subject": subject,
                "predicate": predicate,
                "object": object,
                "valid_from": valid_from,
                "valid_to": valid_to,
                "current": current,
            }));
    }

    let mut conflicts = Vec::new();
    for ((subject, predicate), facts) in grouped {
        let objects = facts
            .iter()
            .filter_map(|fact| fact.get("object").and_then(Value::as_str))
            .collect::<std::collections::HashSet<_>>();
        if objects.len() <= 1 || facts.len() <= 1 {
            continue;
        }
        let triple_ids = facts
            .iter()
            .filter_map(|fact| fact.get("id").and_then(Value::as_str))
            .map(str::to_string)
            .collect::<Vec<_>>();
        conflicts.push(json!({
            "subject": subject,
            "predicate": predicate,
            "triple_ids": triple_ids,
            "facts": facts,
        }));
    }
    conflicts.sort_by(|a, b| {
        a.get("subject")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("subject").and_then(Value::as_str).unwrap_or(""))
            .then_with(|| {
                a.get("predicate")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .cmp(b.get("predicate").and_then(Value::as_str).unwrap_or(""))
            })
    });
    Ok(conflicts)
}

fn tool_names() -> Vec<String> {
    tool_list()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

// ── Tool schema list ──────────────────────────────────────────────────────

/// Protocol-critical tools pinned first-class (loaded into context at session
/// start) via the Anthropic `alwaysLoad` tool-meta hint, so the mandatory Palace
/// Memory Protocol does not depend on Claude Code's ToolSearch deferral. These are
/// exactly the three-hard-trigger tools: SESSION START, BEFORE ANSWERING, AFTER WORK.
/// Requires Claude Code >= 2.1.121. All other tools remain deferrable.
const ALWAYS_LOAD_TOOLS: &[&str] = &[
    // SESSION START
    "palace_status",
    "palace_session_context",
    "palace_diary_search",
    // PROJECT CHECK
    "palace_project_status",
    // BEFORE ANSWERING
    "palace_search",
    "palace_kg_query",
    "palace_preference_search",
    // AFTER WORK
    "palace_diary_write",
    "palace_kg_add",
];

/// Stamp `_meta.anthropic/alwaysLoad = true` onto each protocol-critical tool so
/// clients that honor the hint keep them resident instead of deferring behind
/// tool search. Tools not in [`ALWAYS_LOAD_TOOLS`] are left untouched.
fn pin_protocol_tools(tools: &mut Value) {
    let Some(arr) = tools.as_array_mut() else {
        return;
    };
    for tool in arr {
        let is_protocol = tool
            .get("name")
            .and_then(|n| n.as_str())
            .is_some_and(|name| ALWAYS_LOAD_TOOLS.contains(&name));
        if is_protocol {
            if let Some(obj) = tool.as_object_mut() {
                obj.insert("_meta".to_string(), json!({ "anthropic/alwaysLoad": true }));
            }
        }
    }
}

fn tool_list() -> Value {
    let mut tools = json!([
        {
            "name": "palace_status",
            "description": "Palace overview: total drawers, wing counts, and recent sessions. Pass verbose=true for room counts, the protocol text, and the AAAK spec.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "verbose": {"type": "boolean", "description": "Include per-room counts, the protocol text, and the AAAK spec (default: false)"}
                }
            }
        },
        {
            "name": "palace_gain",
            "description": "Report how much value Palace's MCP tools have delivered, from a local usage log: hits, estimated tokens saved, skipped duplicates, recall rate, latency, and per-project totals. Use it when the user asks whether Palace is paying off; for database or model health use palace_verify instead. Read-only by default. Three options change it: history=true returns raw recent events instead of the summary; record={...} stores feedback on one search hit (a write); reset=true permanently deletes usage events (for one project, or all projects when project is omitted), so only reset when the user asks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "Project to filter by (optional; default is every project)"},
                    "since": {"type": "string", "description": "Time window like 7d, 24h, 30d, or all (default: 30d)"},
                    "history": {"type": "boolean", "description": "Return the most recent usage events instead of the summary"},
                    "limit": {"type": "integer", "description": "Number of events when history=true (default: 20)"},
                    "reset": {"type": "boolean", "description": "Irreversibly delete usage events for `project`, or for all projects if `project` is omitted"},
                    "record": {
                        "type": "object",
                        "description": "Feedback on one search result. When omitted, palace_gain returns the normal read-only summary.",
                        "properties": {
                            "query_id": {"type": "string", "description": "The query_id returned by the palace_search call being rated"},
                            "drawer_id": {"type": "string", "description": "The id of the result drawer being rated"},
                            "verdict": {"type": "string", "enum": ["useful", "not_useful", "wrong_answer"], "description": "Whether the result helped"},
                            "note": {"type": "string", "description": "Optional free-text reason"}
                        },
                        "required": ["query_id", "drawer_id", "verdict"]
                    }
                }
            }
        },
        {
            "name": "palace_verify",
            "description": "Verify Palace MCP health: visible tools, database integrity, embedding status, and model cache.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_recall_check",
            "description": "Test whether known memories can actually be found. For each probe it runs the same hybrid search as palace_search and checks whether a drawer whose source_file equals expected_source appears in the top `limit` results. Returns ok (all passed), passed/failed counts, and per-probe rank, top source and top similarity. Read-only. Use it after mining or switching embedding models to confirm recall; to simply look something up use palace_search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checks": {
                        "type": "array",
                        "description": "Probes to run; at least one is required",
                        "items": {
                            "type": "object",
                            "properties": {
                                "query": {"type": "string", "description": "Search text for this probe"},
                                "expected_source": {"type": "string", "description": "Exact source_file the matching drawer must have to pass"},
                                "wing": {"type": "string", "description": "Restrict the probe to this wing (optional)"},
                                "room": {"type": "string", "description": "Restrict the probe to this room (optional)"}
                            },
                            "required": ["query", "expected_source"]
                        }
                    },
                    "limit": {"type": "integer", "description": "Max results per probe (default 5)"}
                },
                "required": ["checks"]
            }
        },
        {
            "name": "palace_conflicts",
            "description": "Find knowledge-graph facts that may be stale or contradictory: groups of facts with the same subject and predicate but different objects (for example two different values for 'project uses_database'). Each conflict lists the triples with their valid_from/valid_to dates and whether each is still current. Read-only. Use it to audit the graph; resolve a real conflict with palace_kg_invalidate on the outdated fact. For one entity's facts without conflict detection use palace_kg_query.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": {"type": "string", "description": "Only check facts where this entity is the subject or object (optional; default is the whole graph)"}
                }
            }
        },
        {
            "name": "palace_list_wings",
            "description": "List all registered wings with their kind (project/topic), description, project path, last mined time, and drawer counts.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_project_status",
            "description": "Check whether the current project or topic is known to the palace. Returns a state (mined / registered_not_mined / unknown) plus a recommendation. Call this when entering a workspace; if it is unmined, ask the user before calling palace_mine, and offer palace_create_wing for non-repo topics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_path": {"type": "string", "description": "Absolute path to the project/workspace directory"},
                    "wing": {"type": "string", "description": "Optional explicit wing name to check instead of deriving one from the path"}
                },
                "required": ["project_path"]
            }
        },
        {
            "name": "palace_mine",
            "description": "Mine (or re-sync) a CODE REPOSITORY directory into the palace (only after the user agrees). Repos only: chats or non-repo topics have no folder to mine, so use palace_create_wing for those. Accepting this implicitly initialises palace.yaml for first-time repos and then syncs files into the project's wing: new files are added, edited files are re-mined so their drawers reflect the latest content, unchanged files are left alone, and drawers for files deleted from disk are removed. The result's `summary` field reports new/updated/unchanged/removed file counts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_path": {"type": "string", "description": "Absolute path to the project directory to mine"},
                    "wing": {"type": "string", "description": "Override the wing name (defaults to palace.yaml or the directory slug)"},
                    "limit": {"type": "integer", "description": "Max files to process (0 = no limit)"},
                    "dry_run": {"type": "boolean", "description": "Report what would be mined without writing"}
                },
                "required": ["project_path"]
            }
        },
        {
            "name": "palace_create_wing",
            "description": "Declare a wing in the registry. Use kind='topic' for non-repo work (e.g. sales topics) so memories have a dedicated area, or kind='project' to pre-declare a repo wing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Wing name (will be normalised to a slug)"},
                    "kind": {"type": "string", "enum": ["topic", "project"], "description": "Wing kind (default: topic)"},
                    "description": {"type": "string", "description": "What this wing is for (optional)"},
                    "project_path": {"type": "string", "description": "Canonical path for project wings (optional)"}
                },
                "required": ["name"]
            }
        },
        {
            "name": "palace_rename_wing",
            "description": "Rename a wing, or merge it into another wing when the new name already exists (e.g. 'my-proj' into 'my_proj'). Moves every drawer, closet, tunnel and mined-file record; drawer ids stay the same. Cannot be undone. Use only when the user asks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {"type": "string", "description": "The wing to rename or merge away"},
                    "to": {"type": "string", "description": "The new name, or the existing wing to merge into"}
                },
                "required": ["from", "to"]
            }
        },
        {
            "name": "palace_list_rooms",
            "description": "List rooms within a wing (or all rooms if no wing given)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "wing": {"type": "string", "description": "Wing to list rooms for (optional)"}
                }
            }
        },
        {
            "name": "palace_get_taxonomy",
            "description": "Full taxonomy: wing → room → drawer count",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_get_aaak_spec",
            "description": "Get the AAAK dialect specification: the compressed memory format Palace uses.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_search",
            "description": "Semantic search. Returns verbatim drawer content with similarity scores, plus the chunks right before and after each hit (source_context), and current knowledge-graph facts about the query (facts), from any wing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What to search for"},
                    "limit": {"type": "integer", "description": "Max results (default 5)"},
                    "wing": {"type": "string", "description": "Filter by wing (optional)"},
                    "room": {"type": "string", "description": "Filter by room (optional)"},
                    "rerank": {"type": "boolean", "description": "Rerank top hybrid candidates with the local interaction reranker"},
                    "context": {"type": "boolean", "description": "Include each hit's neighbouring chunks (default: true). Pass false for a smaller response."}
                },
                "required": ["query"]
            }
        },
        {
            "name": "palace_check_duplicate",
            "description": "Check if content already exists in the palace before filing",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "content": {"type": "string", "description": "Content to check"},
                    "threshold": {"type": "number", "description": "Similarity threshold 0-1 (default 0.9)"}
                },
                "required": ["content"]
            }
        },
        {
            "name": "palace_add_drawer",
            "description": "File verbatim content into the palace. Checks for duplicates first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "wing": {"type": "string", "description": "Wing (project name)"},
                    "room": {"type": "string", "description": "Room (aspect)"},
                    "content": {"type": "string", "description": "Verbatim content to store"},
                    "source_file": {"type": "string", "description": "Where this came from (optional)"},
                    "added_by": {"type": "string", "description": "Who is filing this (default: mcp)"}
                },
                "required": ["wing", "room", "content"]
            }
        },
        {
            "name": "palace_delete_drawer",
            "description": "Delete a drawer by ID. Irreversible.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "drawer_id": {"type": "string", "description": "ID of the drawer to delete"}
                },
                "required": ["drawer_id"]
            }
        },
        {
            "name": "palace_kg_query",
            "description": "Look up stable facts about one entity in the knowledge graph (subject → predicate → object triples added with palace_kg_add). Returns every matching fact with its direction, valid_from/valid_to dates, confidence, and whether it is still current. Read-only. Use it for durable facts such as 'which database does project X use'; use palace_search for free-text memories and palace_kg_timeline for a chronological history.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": {"type": "string", "description": "Entity name to look up, e.g. a project, person or tool (matched case-insensitively)"},
                    "as_of": {"type": "string", "description": "Only return facts that were valid on this date, YYYY-MM-DD (optional; default returns current and ended facts)"},
                    "direction": {"type": "string", "enum": ["outgoing", "incoming", "both"], "description": "outgoing = facts where the entity is the subject, incoming = where it is the object (default: both)"}
                },
                "required": ["entity"]
            }
        },
        {
            "name": "palace_kg_add",
            "description": "Add a fact to the knowledge graph. Subject → predicate → object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subject": {"type": "string"},
                    "predicate": {"type": "string"},
                    "object": {"type": "string"},
                    "valid_from": {"type": "string", "description": "YYYY-MM-DD (optional)"},
                    "source_closet": {"type": "string", "description": "Closet ID (optional)"}
                },
                "required": ["subject", "predicate", "object"]
            }
        },
        {
            "name": "palace_kg_invalidate",
            "description": "Mark a knowledge-graph fact as no longer true by setting its end date. The fact is kept as history (palace_kg_timeline and as_of queries still see it), not deleted. Only a currently open fact with exactly this subject, predicate and object is changed; if none matches, nothing changes. When a fact changes, call this on the old fact first and then palace_kg_add for the new one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subject": {"type": "string", "description": "Subject of the fact to end, as it was added"},
                    "predicate": {"type": "string", "description": "Predicate of the fact to end, e.g. uses_database"},
                    "object": {"type": "string", "description": "Object of the fact to end"},
                    "ended": {"type": "string", "description": "Date the fact stopped being true, YYYY-MM-DD (default: today)"}
                },
                "required": ["subject", "predicate", "object"]
            }
        },
        {
            "name": "palace_kg_timeline",
            "description": "List knowledge-graph facts in chronological order of valid_from (up to 100), including facts that have since been invalidated, so you can see how something changed over time. Read-only. Use it for 'what happened when' questions; use palace_kg_query for an entity's facts on a given date, and palace_diary_search for session history.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": {"type": "string", "description": "Only include facts where this entity is the subject or object (optional; default is every fact)"}
                }
            }
        },
        {
            "name": "palace_kg_stats",
            "description": "Return summary counts for the knowledge graph: number of entities, total triples, current versus ended facts, and the relationship types (predicates) in use. Read-only, no arguments. Use it to see whether the graph is populated or which predicates exist before calling palace_kg_query; for the drawer store use palace_status, and for the room graph use palace_graph_stats.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_seed_adoption_facts",
            "description": "Write Palace's standard setup facts into the knowledge graph: the supported clients (Cursor, Codex, Claude Code, Claude Desktop), the memory protocol steps, and the memory routing rules, linked to the given project. Safe to re-run: facts that already exist are left unchanged and outdated ones are invalidated, and the result reports inserted, unchanged and invalidated counts. Use it once when adopting Palace in a project; for your own facts use palace_kg_add.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": "string", "description": "Project or entity name the facts are linked to (default: 'current project')"}
                }
            }
        },
        {
            "name": "palace_traverse",
            "description": "Explore related topics by walking outward from a room. Two rooms are connected when they share a wing; the walk goes breadth-first up to max_hops and returns up to 50 rooms with their wings, halls, drawer count, hop distance, and the wings they connect through. If the room does not exist it returns close name suggestions. Read-only. Use it to discover related areas; to find content use palace_search, and for explicit links you created use palace_follow_tunnels.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start_room": {"type": "string", "description": "Exact room name to start from (see palace_list_rooms)"},
                    "max_hops": {"type": "integer", "description": "How many connection steps to follow (default: 2)"}
                },
                "required": ["start_room"]
            }
        },
        {
            "name": "palace_find_tunnels",
            "description": "Find rooms that appear in more than one wing, i.e. shared topics that bridge projects (for example a 'testing' room in two repos). These bridges are computed from drawer placement, unlike the stored links made by palace_create_tunnel. Returns up to 50 rooms, most drawers first, with their wings, halls, drawer count and most recent date. Read-only. Use it to spot cross-project knowledge.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "wing_a": {"type": "string", "description": "Only rooms that include this wing (optional)"},
                    "wing_b": {"type": "string", "description": "Only rooms that also include this second wing (optional)"}
                }
            }
        },
        {
            "name": "palace_graph_stats",
            "description": "Return summary statistics for the room graph: total rooms, how many rooms bridge two or more wings, rooms per wing, and the top bridging rooms. Read-only, no arguments. Use it for a quick map of how projects overlap before calling palace_find_tunnels or palace_traverse; for knowledge-graph counts use palace_kg_stats.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_create_tunnel",
            "description": "Store an explicit link (tunnel) between a room in one wing and a room in another, so palace_follow_tunnels can jump between related areas, e.g. an API repo's 'auth' room and a frontend repo's 'login' room. Wing names are normalised to slugs. The tunnel id is derived from its endpoints and kind, so creating the same tunnel twice is a no-op that returns the same id. Use it when the user points out a relationship palace_find_tunnels cannot infer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "wing_a": {"type": "string", "description": "Wing of the first endpoint"},
                    "room_a": {"type": "string", "description": "Room of the first endpoint"},
                    "wing_b": {"type": "string", "description": "Wing of the second endpoint"},
                    "room_b": {"type": "string", "description": "Room of the second endpoint"},
                    "kind": {"type": "string", "description": "Free-form label for the relationship, e.g. depends_on (default: explicit)"}
                },
                "required": ["wing_a", "room_a", "wing_b", "room_b"]
            }
        },
        {
            "name": "palace_list_tunnels",
            "description": "List the explicit tunnels stored with palace_create_tunnel, newest first, with their ids, both wing/room endpoints, kind and creation time. Read-only. Use it to review links or find a tunnel_id for palace_delete_tunnel; to see the tunnels at one specific room use palace_follow_tunnels.",
            "inputSchema": {"type": "object", "properties": {
                "wing": {"type": "string", "description": "Only tunnels with an endpoint in this wing (optional)"},
                "kind": {"type": "string", "description": "Only tunnels with this kind label (optional)"}
            }}
        },
        {
            "name": "palace_delete_tunnel",
            "description": "Permanently delete one explicit tunnel by id. Only the link is removed; the rooms and their drawers are untouched. Returns success=false if no tunnel had that id. Get ids from palace_list_tunnels or palace_follow_tunnels. Use only when the link is wrong or the user asks.",
            "inputSchema": {"type": "object", "properties": {
                "tunnel_id": {"type": "string", "description": "Id of the tunnel to delete"}
            }, "required": ["tunnel_id"]}
        },
        {
            "name": "palace_follow_tunnels",
            "description": "List the explicit tunnels that touch one room in one wing, in either direction, so you can jump to the linked rooms elsewhere (then search or list drawers there). Read-only; returns each tunnel's id, endpoints, kind and creation time. Only stored tunnels from palace_create_tunnel are followed; for rooms related by shared wings use palace_traverse.",
            "inputSchema": {"type": "object", "properties": {
                "wing": {"type": "string", "description": "Wing of the room to start from"},
                "room": {"type": "string", "description": "Room to start from"}
            }, "required": ["wing", "room"]}
        },
        {
            "name": "palace_get_drawer",
            "description": "Fetch one drawer (a stored memory chunk) by its id, with its full content, wing, room, hall, source file, importance, timestamps and metadata. Read-only; returns an error if the id does not exist. Use it to read the whole drawer behind a search hit or citation; use palace_explain for provenance only and palace_search when you do not know the id.",
            "inputSchema": {"type": "object", "properties": {
                "drawer_id": {"type": "string", "description": "Drawer id, as returned by palace_search or palace_list_drawers"}
            }, "required": ["drawer_id"]}
        },
        {
            "name": "palace_list_drawers",
            "description": "List drawers with optional wing/room filters. Pass verbose=true for hall, chunk_index, created_at, metadata and detected entities.",
            "inputSchema": {"type": "object", "properties": {
                "wing": {"type": "string"},
                "room": {"type": "string"},
                "limit": {"type": "integer"},
                "verbose": {"type": "boolean", "description": "Include every stored field of each drawer (default: false)"}
            }}
        },
        {
            "name": "palace_update_drawer",
            "description": "Replace a drawer's content in place, keeping its id, wing, room and source. The old text is overwritten (no history kept), and the embedding, hall, detected entities and preference data are recomputed so search reflects the new text. Returns success=false if the id does not exist. Use it to correct a memory without changing its id; to add a new memory use palace_add_drawer, and to remove one use palace_forget.",
            "inputSchema": {"type": "object", "properties": {
                "drawer_id": {"type": "string", "description": "Id of the drawer to overwrite"},
                "content": {"type": "string", "description": "New full content; replaces the existing text entirely"}
            }, "required": ["drawer_id", "content"]}
        },
        {
            "name": "palace_hook_settings",
            "description": "Report whether Palace's automatic client hooks are enabled: save_enabled (periodic memory saves during a session) and precompact_enabled (saving before the client compacts context). Read-only, no arguments, and both are currently always true. Use it only to check hook behaviour; hooks themselves are installed with the palace CLI, not through MCP.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_memories_filed_away",
            "description": "Signal that you have finished filing memories after a save prompt from a Palace hook. It stores nothing and always returns success=true; call it after palace_diary_write / palace_add_drawer when a hook asked you to save, so the hook knows the save step is done. No arguments, no side effects.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_list_agents",
            "description": "List the agent names that have a diary in this palace (for example claude-code, codex, cursor). Read-only, no arguments. Use it to find which agent_name to pass to palace_diary_read, or to see who else has worked here before searching all diaries with palace_diary_search all_agents=true.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_diary_write",
            "description": "Write to your personal agent diary. Supports session metadata for warm-start context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent_name": {"type": "string", "description": "Your agent name"},
                    "entry": {"type": "string", "description": "Your diary entry (AAAK format recommended)"},
                    "topic": {"type": "string", "description": "Topic tag (default: general)"},
                    "session_id": {"type": "string", "description": "Session UUID for grouping entries"},
                    "project_path": {"type": "string", "description": "Active project path for warm-start context"},
                    "tags": {"type": "array", "items": {"type": "string"}, "description": "Searchable tags"}
                },
                "required": ["agent_name", "entry"]
            }
        },
        {
            "name": "palace_diary_read",
            "description": "Read an agent's most recent diary entries, newest first, with date, topic, session id, tags and text. Read-only. Use it to review what an agent did lately in order; use palace_diary_search to find entries about a subject, and palace_session_context for warm-start context at session start.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent_name": {"type": "string", "description": "Agent whose diary to read, usually your own name (see palace_list_agents)"},
                    "last_n": {"type": "integer", "description": "Number of most recent entries to return (default: 10)"}
                },
                "required": ["agent_name"]
            }
        },
        {
            "name": "palace_diary_search",
            "description": "Semantic search within diary entries. Set all_agents=true to recall investigations recorded by any agent (cross-agent continuity).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent_name": {"type": "string", "description": "Your agent name (required)"},
                    "query": {"type": "string", "description": "Search query"},
                    "limit": {"type": "integer", "description": "Max results (default: 5)"},
                    "tag": {"type": "string", "description": "Optional tag filter"},
                    "all_agents": {"type": "boolean", "description": "Search every agent's diary instead of only your own (default: false)"},
                    "project_path": {"type": "string", "description": "Restrict results to entries recorded for this project path"}
                },
                "required": ["agent_name", "query"]
            }
        },
        {
            "name": "palace_session_context",
            "description": "Get warm-start context from recent diary entries. Falls back to other agents' recent work for the project when you have none of your own.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent_name": {"type": "string", "description": "Your agent name (required)"},
                    "project_path": {"type": "string", "description": "Restrict and scope fallback recall to this project path"}
                },
                "required": ["agent_name"]
            }
        },
        {
            "name": "palace_remember",
            "description": "File a key fact with high importance (5.0). Shortcut for palace_add_drawer with importance=5.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "The fact to remember"},
                    "wing": {"type": "string", "description": "Wing (default: general)"},
                    "room": {"type": "string", "description": "Room (default: general)"}
                },
                "required": ["text"]
            }
        },
        {
            "name": "palace_forget",
            "description": "Delete a drawer by ID. Use when a memory is outdated or incorrect.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Drawer ID to delete"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "palace_explain",
            "description": "Return full provenance for a drawer: who filed it, when, from which source file, and its importance.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Drawer ID to explain"}
                },
                "required": ["id"]
            }
        },
        {
            "name": "palace_preference_search",
            "description": "Search drawers tagged as preferences or conventions. Use when asking what the user prefers, their coding style, or standing rules.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What to search for"},
                    "limit": {"type": "integer", "description": "Max results (default 10)"},
                    "wing": {"type": "string", "description": "Filter by wing (optional)"},
                    "room": {"type": "string", "description": "Filter by room (optional)"}
                },
                "required": ["query"]
            }
        },
        {
            "name": "palace_export",
            "description": "Export all palace drawers as a portable JSON snapshot (embeddings excluded). Use for backup or migration.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "palace_import",
            "description": "Import drawers from a JSON snapshot produced by palace_export. Skips drawers that already exist (idempotent).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "export_json": {"type": "string", "description": "Full JSON string from a palace_export result"}
                },
                "required": ["export_json"]
            }
        },
        {
            "name": "palace_upgrade_embeddings",
            "description": "Re-embed all drawers with the palace's active embedding model (batched). To switch models use palace_embeddings.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "refresh_preferences": {"type": "boolean", "description": "Also refresh preference-span embeddings"}
                }
            }
        },
        {
            "name": "palace_embeddings",
            "description": "Embedding model management. action=list shows models; status shows the active model and any migration; estimate measures cost of switching to `model` on this machine; migrate rebuilds every vector for `model` in the background while search keeps working, verifies it on this palace, and switches only if it is at least as good; verify/cutover/rollback/cleanup/cancel run single steps. Switching models is the user's choice: run estimate, migrate, cutover, rollback or cleanup only when the user asks for it, never on your own initiative.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "status", "estimate", "migrate", "verify", "cutover", "rollback", "cleanup", "cancel"], "description": "What to do (default: status)"},
                    "model": {"type": "string", "description": "Model id for estimate/migrate (see action=list)"},
                    "force": {"type": "boolean", "description": "cutover/migrate: switch even if verify failed"},
                    "sample": {"type": "integer", "description": "verify: number of probes (default 200)"}
                }
            }
        },
        {
            "name": "palace_prune",
            "description": "Delete drawers filed more than N days ago. Use to keep the palace lean. Irreversible, so export first if unsure.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "older_than_days": {"type": "integer", "description": "Delete drawers filed more than this many days ago"}
                },
                "required": ["older_than_days"]
            }
        },
        {
            "name": "palace_memory_report",
            "description": "Human-readable overview of what the palace remembers: profile, total drawers, wings and rooms with counts, recent diary topics, and top remembered facts. Use this to inspect memory without a UI, ideal for non-developer users who want to see what's stored.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "wing": {"type": "string", "description": "Restrict the report to a single wing (optional)"},
                    "limit": {"type": "integer", "description": "Max recent diary entries and sample drawers to include (default 10)"}
                }
            }
        }
    ]);
    pin_protocol_tools(&mut tools);
    tools
}

/// Prompts advertised to MCP clients (e.g. Claude Desktop) via `prompts/list`.
/// These give non-developer users one-click session continuity without hooks.
fn prompt_list() -> Value {
    json!([
        {
            "name": "continue-session",
            "description": "Load Palace memory before you start: recent work, decisions, and context.",
            "arguments": []
        },
        {
            "name": "save-session",
            "description": "Save what happened this session to Palace memory so it carries over next time.",
            "arguments": [
                {"name": "summary", "description": "Optional one-line summary of what to remember", "required": false}
            ]
        }
    ])
}

/// Resolve a prompt by name into a `prompts/get` result. Wording adapts to the
/// active profile so the guidance reads naturally for the user's use case.
fn prompt_get(config: &PalaceConfig, name: &str) -> Option<Value> {
    let noun = match config.profile() {
        crate::config::Profile::Coding => "project",
        crate::config::Profile::Creative => "world or story",
        crate::config::Profile::Personal => "person or household",
    };
    match name {
        "continue-session" => {
            let text = format!(
                "Before doing anything else, load Palace memory for this {noun}:\n\
                 1. Call palace_status.\n\
                 2. Call palace_session_context(agent_name) for warm-start context.\n\
                 3. Call palace_diary_search for recent work.\n\
                 Then briefly summarise what you found so we can pick up where we left off."
            );
            Some(json!({
                "description": "Load Palace memory for this session",
                "messages": [{"role": "user", "content": {"type": "text", "text": text}}]
            }))
        }
        "save-session" => {
            let text = format!(
                "Save this session to Palace memory for next time:\n\
                 1. Call palace_diary_write with what happened, what changed, and what matters.\n\
                 2. Call palace_kg_add for any stable new facts about this {noun}.\n\
                 3. Use palace_remember (importance=5) for anything critical.\n\
                 Then confirm what you saved."
            );
            Some(json!({
                "description": "Save this session to Palace memory",
                "messages": [{"role": "user", "content": {"type": "text", "text": text}}]
            }))
        }
        _ => None,
    }
}

// ── Argument helpers ──────────────────────────────────────────────────────

fn str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(String::from)
}

fn int_arg(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| {
        if let Some(n) = v.as_i64() {
            Some(n)
        } else if let Some(f) = v.as_f64() {
            Some(f as i64)
        } else if let Some(s) = v.as_str() {
            s.parse().ok()
        } else {
            None
        }
    })
}

fn bool_arg(args: &Value, key: &str) -> bool {
    args.get(key)
        .and_then(|value| {
            value.as_bool().or_else(|| {
                value.as_str().map(|text| {
                    matches!(
                        text.trim(),
                        "1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON"
                    )
                })
            })
        })
        .unwrap_or(false)
}

fn float_arg(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(|v| {
        if let Some(f) = v.as_f64() {
            Some(f)
        } else if let Some(s) = v.as_str() {
            s.parse().ok()
        } else {
            None
        }
    })
}

fn compact_text(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_project_path_ignores_path_shape() {
        assert!(same_project_path("/work/proj", "/work/proj/"));
        assert!(same_project_path(r"\\?\D:\Dev\proj", r"D:\Dev\proj"));
        assert!(same_project_path(r"D:\Dev\proj\", "D:/Dev/proj"));
        assert!(same_project_path(
            r"\\?\UNC\server\share\proj",
            r"\\server\share\proj"
        ));
        assert!(!same_project_path("/work/proj", "/work/proj2"));
        assert_eq!(
            same_project_path(r"D:\Dev\Proj", r"d:\dev\proj"),
            cfg!(windows),
            "case only folds on Windows"
        );
    }

    #[test]
    fn initialize_result_advertises_protocol_instructions() {
        let result = initialize_result("2024-11-05", crate::config::Profile::default(), false);
        let instructions = result
            .get("instructions")
            .and_then(|v| v.as_str())
            .expect("initialize result must carry instructions");
        assert!(
            instructions.contains("MANDATORY"),
            "instructions must contain the memory protocol"
        );
        assert!(
            instructions.contains("tool search"),
            "instructions must tell deferring clients to batch-load protocol tools"
        );
        for tool in ALWAYS_LOAD_TOOLS {
            assert!(
                instructions.contains(tool),
                "instructions must name protocol tool {tool}"
            );
        }
        assert_eq!(result["protocolVersion"], "2024-11-05");
        assert_eq!(result["serverInfo"]["name"], "palace");
    }

    #[test]
    fn protocol_tools_are_pinned_always_load() {
        let tools = tool_list();
        let arr = tools.as_array().expect("tool_list returns an array");

        for tool in arr {
            let name = tool.get("name").and_then(|n| n.as_str()).unwrap();
            let meta = tool
                .get("_meta")
                .and_then(|m| m.get("anthropic/alwaysLoad"));
            if ALWAYS_LOAD_TOOLS.contains(&name) {
                assert_eq!(
                    meta.and_then(|v| v.as_bool()),
                    Some(true),
                    "protocol tool {name} must be pinned alwaysLoad"
                );
            } else {
                assert!(
                    meta.is_none(),
                    "non-protocol tool {name} must not carry alwaysLoad meta"
                );
            }
        }
    }

    #[test]
    fn every_always_load_tool_exists_in_tool_list() {
        let tools = tool_list();
        let names: Vec<&str> = tools
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|n| n.as_str()))
            .collect();
        for pinned in ALWAYS_LOAD_TOOLS {
            assert!(
                names.contains(pinned),
                "pinned tool {pinned} is not present in tool_list"
            );
        }
    }

    #[test]
    fn progress_notification_has_no_id_and_carries_the_caller_token() {
        let token = json!("abc-123");
        let notification = progress_notification(&token, crate::miner::MinePhase::Writing, 3, 10);

        assert_eq!(notification["jsonrpc"], "2.0");
        assert!(
            notification.get("id").is_none(),
            "notifications must not carry an id per the JSON-RPC/MCP spec"
        );
        assert_eq!(notification["method"], "notifications/progress");
        assert_eq!(notification["params"]["progressToken"], token);
        assert_eq!(notification["params"]["progress"], 3);
        assert_eq!(notification["params"]["total"], 10);
        assert_eq!(notification["params"]["message"], "writing");
    }

    #[test]
    fn tool_list_includes_memory_report() {
        let tools = tool_list();
        let names: Vec<&str> = tools
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.get("name").and_then(|n| n.as_str()))
            .collect();
        assert!(names.contains(&"palace_memory_report"));
    }

    #[test]
    fn prompts_are_advertised_and_resolvable() {
        let prompts = prompt_list();
        let names: Vec<&str> = prompts
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p.get("name").and_then(|n| n.as_str()))
            .collect();
        assert!(names.contains(&"continue-session"));
        assert!(names.contains(&"save-session"));

        let cfg = PalaceConfig::new();
        assert!(prompt_get(&cfg, "continue-session").is_some());
        assert!(prompt_get(&cfg, "save-session").is_some());
        assert!(prompt_get(&cfg, "does-not-exist").is_none());
    }
}
