//! Does memory save work when a new session needs something an earlier one had to dig for?
//!
//! `validate` checks the tasks, `run [REPEATS]` does the missing runs, `report [FOLDER]`
//! sums up the published runs in results/, or your own in out/.
//! Settings come from the environment, see README.md.

mod search;
mod sessions;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

const MODEL: &str = "claude-sonnet-5-6";
const WORKERS: usize = 4;
/// Stop starting runs when this share of the plan's allowance is used.
const ALLOWANCE_LIMIT: f64 = 0.80;
const IMAGE: &str = "python:3.13-slim";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("validate") => search::validate(),
        Some("run") => search::run(args.get(2).map_or(Ok(3), |s| s.parse())?),
        Some("report") => search::report(Path::new(args.get(2).map_or("results", String::as_str))),
        _ => bail!("usage: palace-memory-benchmark validate | run [REPEATS] | report"),
    }
}

/// Works through `jobs` in parallel and appends each row to results.jsonl in `out`.
/// Stops after three rows with an error, or when the plan's allowance runs low.
fn queue<J: Sync>(out: &Path, jobs: &[J], work: impl Fn(&J) -> Value + Sync) -> Result<()> {
    // ALLOWANCE_LIMIT in the environment overrides the usual limit for one run.
    let limit = match std::env::var("ALLOWANCE_LIMIT") {
        Ok(text) => text.parse()?,
        Err(_) => ALLOWANCE_LIMIT,
    };
    println!("{} runs to do", jobs.len());
    let path = out.join("results.jsonl");
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let log = Mutex::new(log);
    let (next, errors) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let row = work(job);
                    let failed = !row["error"].is_null();
                    let too_many = failed && errors.fetch_add(1, Ordering::Relaxed) >= 2;
                    let used = row["allowance_used"].as_f64().unwrap_or(0.0);
                    if too_many || used >= limit {
                        stop.store(true, Ordering::Relaxed);
                    }
                    writeln!(log.lock().expect("log lock"), "{row}").expect("cannot write results");
                    println!("{row}");
                }
            });
        }
    });
    if stop.load(Ordering::Relaxed) {
        println!(
            "STOPPED: 3 errors, or {limit} of the plan allowance is used. Run again to continue."
        );
    }
    Ok(())
}

/// Bootstrap interval of the mean, resampling whole tasks.
fn interval(gaps: &[f64]) -> (f64, f64) {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut means: Vec<f64> = (0..10_000)
        .map(|_| {
            let sum: f64 = (0..gaps.len())
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    gaps[(state % gaps.len() as u64) as usize]
                })
                .sum();
            sum / gaps.len() as f64
        })
        .collect();
    means.sort_by(f64::total_cmp);
    (means[250], means[9_749])
}

fn env_path(name: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var(name).with_context(|| format!("set {name}"))?,
    ))
}

fn work_dir() -> Result<PathBuf> {
    env_path("WORK_DIR")
}

struct Session<'a> {
    turns: &'a str,
    /// Id of the session to continue.
    resume: Option<&'a str>,
}

/// Run Claude Code once and return its event stream. `store` turns the Palace plugin on.
/// `tools` must name ToolSearch: without it all plugin tools are loaded into every request,
/// which normal Claude Code does not do.
fn claude(
    work: &Path,
    prompt: &str,
    tools: &[&str],
    store: Option<&Path>,
    session: &Session,
) -> Result<Vec<Value>> {
    let mut command = Command::new(env_path("CLAUDE_EXE")?);
    // Settings of a surrounding Claude session must not reach the agent under test.
    for (name, _) in std::env::vars() {
        let inherited = name.starts_with("CLAUDE")
            || name.starts_with("ANTHROPIC")
            || name.starts_with("PALACE");
        if inherited && name != "CLAUDE_CONFIG_DIR" {
            command.env_remove(name);
        }
    }
    command
        .args(["-p", "--model", MODEL, "--max-turns", session.turns])
        .args([
            "--setting-sources",
            "project",
            "--permission-mode",
            "acceptEdits",
        ])
        .args(["--output-format", "stream-json", "--verbose"])
        .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
        .current_dir(work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(id) = session.resume {
        command.args(["--resume", id]);
    }
    if tools.is_empty() {
        command.args(["--tools", ""]);
    } else {
        command.args(tools);
    }
    if let Some(store) = store {
        command
            .arg("--plugin-dir")
            .arg(env_path("PALACE_PLUGIN")?)
            .env("PALACE_PALACE_PATH", store)
            .env("PALACE_MCP_MODE", "local")
            .env("PALACE_GAIN_DISABLED", "1");
    }
    let mut child = command.spawn().context("cannot start claude")?;
    child
        .stdin
        .take()
        .context("no stdin")?
        .write_all(prompt.as_bytes())?;
    let done = child.wait_with_output()?;
    let events: Vec<Value> = String::from_utf8_lossy(&done.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    if events.is_empty() {
        bail!(
            "claude said nothing: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    }
    Ok(events)
}

/// The closing event. Running out of turns is the agent's failure; other errors are ours.
fn result(events: &[Value]) -> Result<&Value> {
    let end = events
        .iter()
        .rev()
        .find(|e| e["type"] == json!("result"))
        .context("claude did not finish")?;
    if end["is_error"] == json!(true) && end["subtype"] != json!("error_max_turns") {
        bail!("claude failed: {} {}", end["subtype"], end["result"]);
    }
    Ok(end)
}

fn tool_names(events: &[Value]) -> impl Iterator<Item = &str> {
    events
        .iter()
        .filter(|e| e["type"] == json!("assistant"))
        .flat_map(|e| e["message"]["content"].as_array().into_iter().flatten())
        .filter(|c| c["type"] == json!("tool_use"))
        .filter_map(|c| c["name"].as_str())
}

/// `usage` leaves out compaction, `modelUsage` does not.
fn model_usage(end: &Value, key: &str) -> f64 {
    let models = end["modelUsage"].as_object();
    models
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(|m| m[key].as_f64())
        .sum()
}

/// The fullest of the plan's allowance windows, from 0 to 1.
fn allowance_used(events: &[Value]) -> Option<f64> {
    events
        .iter()
        .filter_map(|e| e["rate_limit_info"]["unifiedWindows"].as_object())
        .flat_map(|windows| windows.values())
        .filter_map(|window| window["utilization"].as_f64())
        .reduce(f64::max)
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

struct TestRun {
    passed: bool,
    output: String,
}

/// Run the repo's own tests, or the hidden ones, in a container without network.
fn run_tests(work: &Path, hidden: Option<&Path>) -> Result<TestRun> {
    let mut command = Command::new("docker");
    command.args([
        "run",
        "--rm",
        "--network",
        "none",
        "--memory",
        "512m",
        "--pids-limit",
        "128",
    ]);
    command.args([
        "-e",
        "PYTHONDONTWRITEBYTECODE=1",
        "-e",
        "PYTHONPATH=/work",
        "-w",
        "/work",
    ]);
    command.args(["-v", &format!("{}:/work:ro", path_str(work)?)]);
    if let Some(hidden) = hidden {
        command.args([
            "-v",
            &format!(
                "{}:/hidden/test_hidden.py:ro",
                path_str(&hidden.join("test_hidden.py"))?
            ),
        ]);
    }
    command.args([
        IMAGE, "timeout", "30", "python", "-m", "unittest", "discover", "-s",
    ]);
    command.arg(if hidden.is_some() { "/hidden" } else { "tests" });
    let done = command.output().context("cannot start docker")?;
    let code = done.status.code().unwrap_or(-1);
    let output = String::from_utf8_lossy(&done.stderr).into_owned();
    // 125 to 127 come from docker itself, not from the tests.
    if !(0..125).contains(&code) {
        bail!("docker failed with {code}: {output}");
    }
    Ok(TestRun {
        passed: code == 0,
        output,
    })
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn path_str(path: &Path) -> Result<String> {
    Ok(path.to_str().context("path is not UTF-8")?.to_string())
}

pub fn rows(out: &Path) -> Result<Vec<Value>> {
    Ok(fs::read_to_string(out.join("results.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_out_of_turns_is_a_result_and_other_errors_are_not() {
        let end = |subtype: &str| [json!({"type": "result", "is_error": true, "subtype": subtype})];
        assert!(result(&end("error_max_turns")).is_ok());
        assert!(result(&end("error_during_execution")).is_err());
        assert!(result(&[]).is_err());
    }

    #[test]
    fn takes_the_fullest_allowance_window() {
        let events = [json!({"rate_limit_info": {"unifiedWindows": {
            "five_hour": {"utilization": 0.3}, "seven_day": {"utilization": 0.6}}}})];
        assert_eq!(allowance_used(&events), Some(0.6));
    }

    #[test]
    fn interval_of_equal_gaps_is_that_gap() {
        assert_eq!(interval(&[10.0, 10.0, 10.0]), (10.0, 10.0));
    }
}
