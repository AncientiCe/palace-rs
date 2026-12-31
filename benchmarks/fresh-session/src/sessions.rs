//! Two sessions on one problem: the first finds the cause, the second makes the fix.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::{
    allowance_used, claude, copy_dir, hash, interval, model_usage, result, run_tests, tool_names,
    work_dir, Session,
};

const TURNS: &str = "50";

/// A problem for two sessions. The first gets `find`, the second `fix`; `told` skips the first.
pub struct Case {
    pub repo: PathBuf,
    /// Holds test_hidden.py.
    pub hidden: PathBuf,
    pub guide: &'static str,
    /// Folders that are put back before session 2.
    pub code: &'static [&'static str],
    pub find: String,
    pub fix: String,
    pub told: String,
    pub tools: Vec<&'static str>,
}

pub fn two_sessions(
    out: &Path,
    suite: &str,
    name: &str,
    condition: &str,
    case: &Case,
) -> Result<Value> {
    // The agent sees its folder name, so it must not give the condition away.
    let folder = work_dir()?.join(format!("{:016x}", hash(&format!("{suite}-{name}"))));
    if folder.exists() {
        fs::remove_dir_all(&folder)?;
    }
    let work = folder.join("project");
    copy_dir(&case.repo, &work)?;
    fs::write(work.join("CLAUDE.md"), case.guide)?;
    let mut store = None;
    if condition == "claude_md_palace" {
        let empty = folder.join("store");
        fs::create_dir_all(&empty)?;
        store = Some(empty);
    }
    let logs = out.join("runs").join(name);
    fs::create_dir_all(&logs)?;
    let session = Session {
        turns: TURNS,
        resume: None,
    };
    let run = |number: usize, prompt: &str| -> Result<(Value, Vec<Value>)> {
        let events = claude(&work, prompt, &case.tools, store.as_deref(), &session)?;
        let lines: Vec<String> = events.iter().map(Value::to_string).collect();
        fs::write(
            logs.join(format!("events-{number}.jsonl")),
            lines.join("\n"),
        )?;
        let end = result(&events)?;
        let palace = tool_names(&events)
            .filter(|n| n.starts_with("mcp__plugin_palace"))
            .count();
        let helpers = tool_names(&events).filter(|n| *n == "ToolSearch").count();
        let new = model_usage(end, "inputTokens") + model_usage(end, "cacheCreationInputTokens");
        let row = json!({
            "ended": end["subtype"],
            "new_input": new,
            "cached_input": model_usage(end, "cacheReadInputTokens"),
            "output": model_usage(end, "outputTokens"),
            "list_price_usd": model_usage(end, "costUSD"),
            "work_steps": tool_names(&events).count() - palace - helpers,
            "palace_calls": palace + helpers,
            "seconds": end["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0,
        });
        Ok((row, events))
    };
    let mut first = Value::Null;
    if condition != "told" {
        first = run(1, &case.find)?.0;
        // Whatever session 1 did to the code, session 2 starts from the original.
        for part in case.code {
            let part_work = work.join(part);
            if part_work.exists() {
                fs::remove_dir_all(&part_work)?;
            }
            copy_dir(&case.repo.join(part), &part_work)?;
        }
    }
    let prompt = if condition == "told" {
        &case.told
    } else {
        &case.fix
    };
    let (second, events) = run(2, prompt)?;
    let hidden = run_tests(&work, Some(&case.hidden))?;
    fs::write(logs.join("hidden_tests.txt"), &hidden.output)?;
    Ok(json!({
        "pass": hidden.passed, "session1": first, "session2": second,
        "allowance_used": allowance_used(&events),
    }))
}

pub fn summary(good: &[&Value], conditions: &[&str]) {
    for condition in conditions {
        let mine: Vec<&&Value> = good
            .iter()
            .filter(|r| r["condition"] == json!(condition))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let solved = mine.iter().filter(|r| r["pass"] == json!(true)).count();
        println!("\n{condition}: session 2 solved {solved}/{}", mine.len());
        for key in [
            "tokens",
            "new_input",
            "cached_input",
            "output",
            "list_price_usd",
            "work_steps",
            "palace_calls",
            "seconds",
        ] {
            let mean =
                |s: &str| mine.iter().map(|r| size(&r[s], key)).sum::<f64>() / mine.len() as f64;
            println!(
                "  {key:15} session 1 {:10.3}  session 2 {:10.3}",
                mean("session1"),
                mean("session2")
            );
        }
    }
}

fn size(session: &Value, key: &str) -> f64 {
    let get = |k: &str| session[k].as_f64().unwrap_or(0.0);
    match key {
        "tokens" => get("new_input") + get("cached_input") + get("output"),
        _ => get(key),
    }
}

/// Session 2 of condition `a` against `b`: the mean over tasks of the relative difference.
pub fn compare(good: &[&Value], tasks: &[&str], a: &str, b: &str) -> Result<()> {
    if [a, b]
        .iter()
        .any(|c| !good.iter().any(|r| r["condition"] == json!(c)))
    {
        return Ok(());
    }
    for key in ["list_price_usd", "tokens", "work_steps"] {
        let mut gaps = Vec::new();
        for task in tasks {
            let mean = |condition: &str| -> Result<f64> {
                let mine: Vec<f64> = good
                    .iter()
                    .filter(|r| r["task"] == json!(task) && r["condition"] == json!(condition))
                    .map(|r| size(&r["session2"], key))
                    .collect();
                (!mine.is_empty())
                    .then(|| mine.iter().sum::<f64>() / mine.len() as f64)
                    .context("missing runs")
            };
            gaps.push(100.0 * (mean(a)? / mean(b)? - 1.0));
        }
        let (low, high) = interval(&gaps);
        let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
        println!(
            "session 2 {key}, {a} against {b}: {mean:+.1}% [{low:+.1}, {high:+.1}], {} tasks",
            gaps.len()
        );
    }
    Ok(())
}
