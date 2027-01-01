//! What an agent is told at the start of a session, run through the real
//! binary: an empty palace must not send it looking for memories, and the rules
//! must reach it once.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

const NOTHING_STORED: &str = "Nothing is stored in Palace yet";
const START_CALLS: &str = "`palace_status` → `palace_session_context";
const PROMPT: &str = "add a flag to print the version string";
const HISTORY_PROMPT: &str = "what happened last time we touched the release pipeline?";

/// Run `palace` with `input` on stdin and return the JSON it prints.
fn palace(store: &Path, args: &[&str], env: &[(&str, &str)], input: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_palace"))
        .args(args)
        .env("HOME", store)
        .env("PALACE_PALACE_PATH", store)
        .env("PALACE_MCP_MODE", "local")
        .env("PALACE_PROFILE", "coding")
        .env_remove("PALACE_SESSION_HOOKS")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{input}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{args:?} failed");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The text a Claude Code hook adds to the conversation, empty if none.
fn hook(store: &Path, event: &str, env: &[(&str, &str)], prompt: &str) -> String {
    let input = json!({"session_id": "s1", "cwd": "/work/proj", "prompt": prompt});
    let args = ["hook", event, "--client", "claude", "--plugin"];
    palace(store, &args, env, &input)["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn instructions(store: &Path, env: &[(&str, &str)]) -> String {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}});
    palace(store, &["mcp"], env, &request)["result"]["instructions"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Call a Palace tool on the store, as the MCP server would.
fn call(store: &Path, tool: &str, args: Value) {
    let conn = palace::db::open(&store.join("palace.db")).unwrap();
    let config = palace::config::PalaceConfig::new();
    palace::mcp_server::dispatch_tool(&conn, &config, tool, &args);
}

fn save_a_note(store: &Path) {
    call(
        store,
        "palace_remember",
        json!({"text": "Parcels leave at 15:15.", "wing": "shop", "room": "facts"}),
    );
}

#[test]
fn empty_palace_says_so_and_still_asks_to_save() {
    let store = TempDir::new().unwrap();
    let text = hook(store.path(), "session-start", &[], "");

    assert!(text.contains(NOTHING_STORED), "{text}");
    assert!(!text.contains(START_CALLS), "{text}");
    for save in [
        "palace_diary_write",
        "palace_remember",
        "palace_kg_add",
        "palace_kg_invalidate",
        "did NOT work",
    ] {
        assert!(text.contains(save), "{save} missing: {text}");
    }
}

/// Agents that saw facts as one item in a list wrote a note and stopped, so
/// the fact has to be asked for along with it.
#[test]
fn empty_palace_asks_for_a_note_and_a_fact() {
    let store = TempDir::new().unwrap();
    let text = hook(store.path(), "session-start", &[], "");
    let both = text.find("save BOTH").unwrap_or_else(|| panic!("{text}"));
    let note = text.find("1. `palace_diary_write`").unwrap();
    let fact = text.find("2. `palace_kg_add`").unwrap();
    assert!(both < note && note < fact, "{text}");
}

#[test]
fn empty_palace_does_not_send_prompts_looking_for_memories() {
    let store = TempDir::new().unwrap();
    for prompt in [PROMPT, HISTORY_PROMPT] {
        assert_eq!(hook(store.path(), "user-prompt-submit", &[], prompt), "");
    }
}

#[test]
fn empty_palace_still_reminds_a_busy_session_to_save() {
    let store = TempDir::new().unwrap();
    for _ in 0..3 {
        hook(store.path(), "post-tool-use", &[], "");
    }
    let text = hook(store.path(), "user-prompt-submit", &[], PROMPT);
    assert!(text.contains("palace_diary_write"), "{text}");
    assert!(!text.contains("palace_search"), "{text}");
}

#[test]
fn lookups_return_once_a_note_or_only_a_fact_is_stored() {
    let noted = TempDir::new().unwrap();
    save_a_note(noted.path());
    let known = TempDir::new().unwrap();
    call(
        known.path(),
        "palace_kg_add",
        json!({"subject": "shop", "predicate": "pickup", "object": "15:15"}),
    );
    for store in [noted.path(), known.path()] {
        let text = hook(store, "session-start", &[], "");
        assert!(!text.contains(NOTHING_STORED), "{text}");
        assert!(text.contains(START_CALLS), "{text}");
        let text = hook(store, "user-prompt-submit", &[], PROMPT);
        assert!(text.contains("Palace not consulted yet"), "{text}");
    }
}

/// In remote mode the memories are on the server, so an empty local file
/// says nothing about what is stored.
#[test]
fn remote_mode_never_claims_the_palace_is_empty() {
    let store = TempDir::new().unwrap();
    let remote = [("PALACE_MCP_MODE", "remote")];
    let text = hook(store.path(), "session-start", &remote, "");
    assert!(!text.contains(NOTHING_STORED), "{text}");
    assert!(text.contains(START_CALLS), "{text}");
    let text = hook(store.path(), "user-prompt-submit", &remote, PROMPT);
    assert!(text.contains("Palace not consulted yet"), "{text}");
}

#[test]
fn server_sends_the_full_rules_unless_hooks_already_do() {
    let store = TempDir::new().unwrap();
    let full = instructions(store.path(), &[]);
    assert!(full.contains("SESSION START"), "{full}");

    let short = instructions(store.path(), &[("PALACE_SESSION_HOOKS", "1")]);
    assert!(!short.contains("SESSION START"), "{short}");
    // Subagents get these instructions but no session-start message.
    for tool in ["palace_search", "palace_diary_write"] {
        assert!(short.contains(tool), "{tool} missing: {short}");
    }
    assert!(short.len() < 600, "{} bytes: {short}", short.len());
}

#[test]
fn claude_plugin_tells_the_server_that_its_hooks_send_the_rules() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin/.mcp.json");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(
        config["mcpServers"]["palace"]["env"]["PALACE_SESSION_HOOKS"],
        "1"
    );
}

/// With the server's copy gone, the hook's rules must fit the user's profile.
#[test]
fn session_start_rules_follow_the_profile() {
    let store = TempDir::new().unwrap();
    save_a_note(store.path());
    let creative = [("PALACE_PROFILE", "creative")];
    let text = hook(store.path(), "session-start", &creative, "");
    assert!(text.contains("CANON-FIRST"), "{text}");
    assert!(!text.contains("CODE-SEARCH-FIRST"), "{text}");
}
