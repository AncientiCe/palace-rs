<p align="center">
  <img src="docs/images/banner.svg" alt="palace banner: decisions, commands, and preferences from today's session go into a local palace, so the agent's next session remembers them" width="100%">
</p>

<p align="center">
  <a href="https://github.com/AncientiCe/palace-rs/actions/workflows/ci.yml"><img alt="CI status" src="https://github.com/AncientiCe/palace-rs/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/AncientiCe/palace-rs/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/AncientiCe/palace-rs?sort=semver"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue"></a>
  <img alt="Platforms: Linux, macOS, Windows" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-informational">
  <img alt="Rust 1.91+" src="https://img.shields.io/badge/rust-1.91%2B-orange?logo=rust">
  <a href="https://registry.modelcontextprotocol.io"><img alt="Listed in the MCP registry" src="https://img.shields.io/badge/MCP-registry-8250df"></a>
  <a href="https://mcpservers.org/servers/ancientice/palace-rs"><img alt="Listed on mcpservers.org" src="https://mcpservers.org/badge.svg"></a>
  <a href="https://glama.ai/mcp/servers/AncientiCe/palace-rs"><img alt="palace-rs MCP server on Glama" src="https://glama.ai/mcp/servers/AncientiCe/palace-rs/badges/score.svg"></a>
  <img alt="Works with Claude Code, Codex, Cursor, Gemini CLI, VS Code, OpenCode, Cline, Zed, Goose, Windsurf, Antigravity and Claude Desktop" src="https://img.shields.io/badge/works%20with-12%20AI%20agents-8A2BE2">
</p>

<p align="center">
  <b>Local-first memory for coding agents.</b><br>
  Your agent remembers decisions, fixes, commands, and preferences between sessions.<br>
  One binary, one SQLite file, no API keys, no cloud.
</p>

<p align="center">
  <b>99.1% R@5 on <a href="#longmemeval">LongMemEval S</a></b> with the optional <code>leaf-mt-q8</code> model, 98.7% with the default.<br>
  No re-ranker, no LLM, no API calls. Both models are under 25 MB and run on your CPU.
</p>

<p align="center">
  <b>For teams:</b> <a href="https://palacememory.com/trial?utm_source=github&utm_medium=readme&utm_campaign=trial_60d&utm_content=top">Palace Server</a>, shared self-hosted memory. 60-day trial, no card.
</p>

<p align="center">
  <a href="#-quick-start">Quick start</a> ·
  <a href="#-install">Install</a> ·
  <a href="#-how-it-works">How it works</a> ·
  <a href="#-supported-clients">Clients</a> ·
  <a href="#-cli-reference">CLI</a> ·
  <a href="#-mcp-tools">MCP tools</a> ·
  <a href="#-faq">FAQ</a>
</p>

---

Palace gives Claude Code, Codex, Cursor, Gemini CLI, VS Code, OpenCode,
Cline, Zed, Goose, Windsurf, Antigravity, and Claude Desktop a memory that
lasts between sessions. It stores what happened verbatim, recalls it
automatically when it's relevant, and cites where each answer came from.

```text
You:    why did we switch the queue to SQLite last month?
Agent:  [palace_search → wing my_api, room decisions, filed 2026-09-03]
        You dropped Redis because the deploy target had no persistent volume.
        The benchmark you ran is in the same drawer.
```

**Coming from claude-mem or Python MemPalace?** One command brings your
history across: `palace migrate --claude-mem`, or `palace migrate`. See
[Coming from another memory tool](#-coming-from-another-memory-tool).

**Using Palace? Tell me.** One line in
[Show and tell](https://github.com/AncientiCe/palace-rs/discussions/categories/show-and-tell)
about which agents you use it with and what it remembers for you helps more
than a star. Prefer email? Write to contact@palacememory.com.

---

## 🧭 Why Palace

Every new agent session starts with no memory. You explain the architecture
again. The agent repeats a fix you rejected last week. It greps the whole repo
to rediscover a convention you settled months ago.

Palace fixes that by:

- **Storing text verbatim.** Code, notes, and conversations are stored as
  written, not as an LLM summary that loses detail.
- **Running locally.** Embeddings come from `all-MiniLM-L6-v2` (or another
  [supported model](#embedding-models)) on ONNX Runtime, on your CPU. Nothing leaves your machine unless you turn on
  [remote mode](#remote-mode-shared-team-memory).
- **Recalling without being asked.** Hooks inject relevant memory when a
  session starts, when you send a prompt, and while the agent investigates.
  The agent does not need to remember to search.
- **Citing sources.** Every result carries its wing, room, source file, drawer
  id, and score breakdown, so you can check where an answer came from.
- **Shipping as one binary.** No Python, no vector database, no Docker. One
  `palace` executable and one `palace.db` file.

It also works outside software projects. The `creative` and `personal`
[profiles](#profiles) adapt it for worldbuilding, fiction, coaching, or
household notes.

---

## 📦 Install

Pick one. Each method installs the `palace` binary. Run `palace install`
afterwards to connect your agents.

**macOS / Linux**

```bash
curl -fsSL https://raw.githubusercontent.com/AncientiCe/palace-rs/main/scripts/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/AncientiCe/palace-rs/main/scripts/install.ps1 | iex
```

The scripts download the matching GitHub Release binary, verify its SHA-256
checksum, and install it. To upgrade later, run the same command again.
The Linux binary needs glibc 2.39 or newer (Ubuntu 24.04+, Debian 13+).
Older systems such as Ubuntu 22.04 can't run Palace, not even built from
source: the ONNX Runtime library it links needs glibc 2.38 or newer. On Linux
ARM64 there is no release binary yet, so build from source (below).

**Homebrew (macOS Apple Silicon / Linux x86_64)**

```bash
brew tap AncientiCe/palace
brew install palace
```

To upgrade, refresh the tap first. Without `brew update`, Homebrew can keep
reporting the old version as already installed:

```bash
brew update && brew upgrade palace
```

When a release changes the memory protocol rule (the CHANGELOG says so), run
`palace install` again afterwards so your agents get the new rule text.

**Claude Code plugin.** After installing the binary with one of the methods
above, Claude Code users can add Palace as a plugin instead of running
`palace install --client claude`:

```
/plugin marketplace add AncientiCe/palace-rs
/plugin install palace@palace-rs
```

The plugin brings the MCP server and the memory hooks, and calls `palace` from
your `PATH`. It also needs Node.js (`node` on your `PATH`): the plugin starts
the MCP server and the hooks through a small Node script, and without `node`
they fail to start without an error message. It can't write `~/.claude/CLAUDE.md`, so run `palace install` too
if you want the always-on rule. While the plugin is enabled, `palace install`
writes only the rule and removes its own Claude Code MCP entry and hooks, so
nothing runs twice. Hooks left in `settings.json` by an earlier install stay
silent while the plugin is on.

**MCP registry / MCPB bundle.** Palace is listed in the official
[MCP registry](https://registry.modelcontextprotocol.io) as
`io.github.AncientiCe/palace-rs`. Each release also ships a `palace-<version>.mcpb`
bundle (Linux x86_64, macOS arm64, Windows x86_64) for one-click install in
MCPB-aware hosts such as Claude Desktop.

**From source**

With Rust 1.91 or newer, install the published crate:

```bash
cargo install palace-rs --locked   # installs the palace binary into ~/.cargo/bin
```

Or build a checkout:

```bash
git clone https://github.com/AncientiCe/palace-rs && cd palace-rs
cargo build --release   # binary at target/release/palace
```

On Linux the build also needs a C/C++ compiler, `pkg-config` and the OpenSSL
headers (`build-essential pkg-config libssl-dev` on Debian and Ubuntu).

| Platform | Status |
|---|---|
| Linux x86_64 | Supported (glibc 2.39 or newer) |
| Linux ARM64 | No release binary yet; build from source (not tested) |
| macOS Apple Silicon | Supported |
| Windows x86_64 | Supported |
| Windows ARM64 | Supported (install script) |
| macOS Intel | Not supported (no ONNX Runtime build) |

The embedding model (~23 MB) downloads from Hugging Face the first time you
mine or search, then stays cached in `~/.cache/huggingface`.

---

## ⚡ Quick start

```bash
palace install            # connect every supported agent on this machine
palace doctor             # check that every client is wired up
palace init ~/my-project --yes --auto-mine   # detect rooms, write palace.yaml, mine
```

Restart your agent app so it reloads its MCP config. Then try:

> "What do we know about how this project handles database migrations?"

The agent should call `palace_search` and answer from memory, citing the
drawer it used. You can also search from the terminal:

```bash
palace search "how did we decide on the database schema"
```

From then on, the agent writes a diary entry after substantial work and stores
durable decisions as facts. Tomorrow's session, from any of your agents, picks
up where today's left off.

---

## 🔍 How it works

### The palace

Memory is organised like a building, which keeps search focused:

<p align="center">
  <img src="docs/images/structure.svg" alt="Inside a palace: a project wing my_api with rooms backend, decisions, and testing full of drawers; a topic wing sales_notes; a knowledge graph fact my_api uses_queue SQLite; and agent diaries from claude and codex" width="100%">
</p>

<sub><i>Figure 1. One palace holds many wings. Rooms group drawers, and the knowledge graph and diaries sit alongside them.</i></sub>

| Concept | What it is | Example |
|---|---|---|
| **Wing** | A project or a topic | `my_api`, `sales_notes` |
| **Room** | An area inside a wing | `backend`, `testing`, `decisions` |
| **Drawer** | One chunk of verbatim text plus its embedding and metadata | a paragraph of `db.rs`, a diary entry |
| **Knowledge graph** | Time-stamped facts: subject → predicate → object | `my_api → uses_queue → SQLite` (valid from 2026-09-03) |
| **Diary** | Per-agent session notes for continuity | "Fixed the flaky migration test by…" |
| **Tunnel** | A link between rooms in different wings | `my_api/auth` ↔ `my_web/login` |

Wings are either **project** wings (a folder on disk, created by `palace mine`)
or **topic** wings (no folder, such as chat history or meeting notes, created
with `palace_create_wing`).

### Retrieval

```mermaid
flowchart LR
    Q["💬 Question<br/>from you or the agent"] --> S["Sanitize<br/>strip pasted dumps"]
    S --> I["Classify intent<br/>decision · how_to · preference …"]
    I --> H["Hybrid search<br/>BM25 + cosine"]
    H --> B["Coding boosts<br/>+ preference pass"]
    B --> R{"Rerank?<br/>optional"}
    R --> OUT["📎 Results<br/>scores + source + neighbours"]
    DB[("palace.db<br/>local embeddings")] -.-> H
```

<sub><i>Figure 2. What happens to a query. Everything runs locally on your CPU.</i></sub>

Search fuses BM25 keyword scoring with cosine similarity over local
embeddings. It then applies intent boosts for coding questions. Each query is
classified as `preference`, `decision`, `how_to`, `definition`, `temporal`, or
`unknown`. Preference-shaped questions ("how do I like my commits?") get a
dedicated pass against tagged preference spans. A local cross-encoder
reranker is available as an option (`--rerank` or `PALACE_RERANK=1`).

### Embedding models

Palace ships with `all-MiniLM-L6-v2` and can switch a palace to another
local model. Every vector is rebuilt from the stored text, so switching never
loses memory.

| Model id | Model | Precision | Notes |
|---|---|---|---|
| `minilm-l6-v2-q8` | all-MiniLM-L6-v2 | int8 | Default for new palaces: same recall as fp32, faster indexing, 23 MB download |
| `minilm-l6-v2` | all-MiniLM-L6-v2 | fp32 | Palaces created before 0.19 run on it (90 MB download) |
| `bge-small` | bge-small-en-v1.5 | fp32 | Experimental, about 2x slower indexing |
| `bge-small-q8` | bge-small-en-v1.5 | int8 | Experimental |
| `bge-base-q8` | bge-base-en-v1.5 | int8 | Experimental, 768-dim |
| `leaf-mt-q8` | mdbr-leaf-mt | int8 | Optional, better recall than MiniLM on LongMemEval and LoCoMo at the same speed on CPU; 768-dim, 24 MB download |
| `qwen3-0.6b` | Qwen3-Embedding-0.6B | fp32 | Optional, best recall on long conversations; 1024-dim, 2.4 GB download, needs a GPU to index |

The BGE models scored below MiniLM on the coding-agent eval and about level
on probes from a real palace (see the [bake-off](#embedding-model-bake-off)).
You can try them on your own palace: verification decides whether it
switches.

`leaf-mt-q8` needs no GPU. It beats MiniLM on LongMemEval M and LoCoMo and is
level on BEAM sessions, but returns about 2 points fewer of BEAM's evidence
turns within 8,000 tokens (see
[docs/benchmarks.md](docs/benchmarks.md#embedding-models-compared)). Its
vectors take twice the space of MiniLM's. On a copy of a real palace (12,613
drawers) it scored 0.675 at recall@5 on the verify probes against MiniLM's
0.690, so `migrate` stopped after verify. If that happens on yours, check the
recall lines, then keep MiniLM or run `palace embeddings cutover --force`.

`qwen3-0.6b` beats MiniLM on LongMemEval M, LoCoMo, BEAM and the coding-agent
eval and ties it on LongMemEval S (see
[docs/benchmarks.md](docs/benchmarks.md#embedding-models-compared)). It is off
unless you migrate to it: a 0.6B decoder is too slow to index a palace on
CPU, so set `PALACE_EMBED_GPU=0` (the first GPU; Windows, through DirectML)
for the process that runs the migration and the server. Queries then take
about 30 ms. Each model ranks with its own cosine floor and cosine/BM25
weights, so switching models also switches the weights. Its query latency is
above the default verify budget, so `migrate` usually stops after verify:
check the recall lines, then run `palace embeddings cutover --force`.

```bash
palace embeddings list                       # models, which is active, which are downloaded
palace embeddings estimate minilm-l6-v2-q8   # time, disk and latency, measured on this machine
palace embeddings migrate minilm-l6-v2-q8    # build, verify, switch (e.g. an older fp32 palace)
palace embeddings rollback                   # back to the previous model, instantly
palace embeddings cleanup                    # drop the previous model's vectors
```

`migrate` builds the new vectors in batches while search keeps using the
current model, so it is safe to interrupt and rerun. When the vectors are
built, it checks the new model against the current one on 200 known-item
probes taken from your palace (hybrid and vector-only recall@1/@5, plus query
latency). It switches only if recall@5 drops by at most 0.01 and p95 query
latency stays within budget. The budget is twice the current model's p95, and
at least 25 ms. Run `palace embeddings cutover --force` to switch anyway, or
`palace embeddings cancel` to keep the current model.

Setting `embedding_model` in `config.json` (or `PALACE_EMBEDDING_MODEL`)
picks the model for a new, empty palace. An existing palace never switches
on its own. `palace status`, `palace_status`, and `palace_session_context`
report the pending migration until you run `migrate`. Nothing migrates on
its own: you run `migrate`, or ask your agent to, which uses the
`palace_embeddings` MCP tool (it runs the same steps in the background of
the server). In remote mode the server owns the model, so these commands run on the server.

Agent-generated query dumps are cleaned up before retrieval. Results come back
with score provenance (`combined`, `cosine`, `bm25`, `coding_boost`,
`preference_match`, `mined_discount`, `repeat_discount`, `rerank_score`,
`intent`) and the
chunks right before and after each hit in its source file. Pass
`context: false` to `palace_search` to leave those out.

A search also returns up to three current knowledge-graph facts that share words
with the question, so a fact saved with `palace_kg_add` is found without knowing
its exact subject. Facts belong to no wing: they appear whatever `wing` or `room`
you filter by. Ended facts are left out; `palace_kg_query` still shows them.

A question in plain words favours memories you or your agent filed over mined
project files that share its words. A query that names code (an identifier, a
path, a file name) ranks filed and mined drawers alike.

### Automatic recall (hooks)

`palace install` registers user-level hooks, so memory works in every project
without editing per-project files:

<p align="center">
  <img src="docs/images/hooks.svg" alt="One agent session, four hooks: session start, prompt submit, and post tool use recall from palace.db; stop asks the agent to save a diary entry and decisions" width="100%">
</p>

<sub><i>Figure 3. Three hooks read memory into the session. The fourth makes sure the session's lessons get written back.</i></sub>

| Hook | What it does |
|---|---|
| **Session start** | Injects the memory protocol, your standing rules from `general/preferences` (verbatim, in every project), recent diary entries for this project (from any agent), and the top drawers of the project's wing. |
| **Prompt submit** | Searches Palace with your actual question and injects matching drawers before the agent answers. If a history question finds nothing, it tells the agent to run `palace_search`. In Claude Code it also adds a one-line reminder until the session calls a Palace tool. Skips short prompts and slash commands. Claude Code and Codex only. |
| **Post tool use** | While the agent greps and reads files, recalls related memory so earlier decisions surface without a search. In Claude Code it also records the session's Palace calls. |
| **Stop** | If the session did real work but saved nothing, asks the agent once to write a diary entry and record decisions before it finishes. In Claude Code this is judged per session, including sessions that never used Palace; other agents use a recent-activity window. |

Auto-recall is limited to the current project. Drawers from your other
project wings and diaries from other projects stay out. Topic wings still
appear.

All hooks fail open: if the palace is missing, the agent works as normal. While
the palace is empty, the hooks tell the agent there is nothing to look up and
only ask it to save.

### The memory protocol

`palace install` also writes a short rule into each client's instruction file.
The rule tells the agent when to use memory:

1. **Session start:** `palace_status` → `palace_session_context` → `palace_diary_search`.
2. **Before answering** a question about past decisions, preferences, or
   history: `palace_search` and `palace_kg_query`, before grep.
3. **After work:** `palace_diary_write`, plus `palace_kg_add` for durable facts.

Grep remains the right first tool for current symbols, exact definitions, and
code that may have changed since it was mined.

The nine protocol tools are marked `_meta."anthropic/alwaysLoad" = true`, so
Claude Code 2.1.121 and later keeps them loaded instead of deferring them
behind tool search.

### Memory layers

| Layer | Name | Contents |
|---|---|---|
| L0 | Identity | `~/.palace/identity.txt`, always loaded (~100 tokens) |
| L1 | Essential story | Top drawers by importance, grouped by room (~600–900 tokens) |
| L2 | On demand | Wing- and room-filtered retrieval |
| L3 | Deep search | Full hybrid search across the palace |

`palace wake-up` prints L0 and L1. Agents reach L2 and L3 through MCP tools.

---

## 🔌 Supported clients

`palace install` configures every supported client by default
(`--client all`). Gemini CLI, VS Code, Windsurf, Antigravity, OpenCode, Cline, Zed and
Goose are included only when their config folder exists, so Palace never sets up an agent you don't
have. Use `--client <name>` to configure one explicitly.

| Client | `--client` | MCP config | Rule file | Hooks |
|---|---|---|---|---|
| Claude Code | `claude` | `~/.claude.json` | `~/.claude/CLAUDE.md` | `~/.claude/settings.json` |
| Codex | `codex` | `~/.codex/config.toml` | `~/.codex/AGENTS.md` | `~/.codex/hooks.json` (run `/hooks` once in the Codex CLI to trust them) |
| Cursor | `cursor` | `~/.cursor/mcp.json` | `~/.cursor/rules/palace.mdc` | `~/.cursor/hooks.json` |
| Gemini CLI | `gemini` | `~/.gemini/settings.json` | `~/.gemini/GEMINI.md` | `~/.gemini/settings.json` (run only in folders you trust in Gemini) |
| VS Code (Copilot) | `vscode` | `Code/User/mcp.json` | `Code/User/prompts/palace.instructions.md` | `~/.copilot/hooks/palace.json` (no prompt-time recall: VS Code can't inject there) |
| OpenCode | `opencode` | `~/.config/opencode/opencode.json` | `~/.config/opencode/palace.md`, listed under `instructions` | `~/.config/opencode/plugins/palace.js` |
| Cline | `cline` | `~/.cline/data/settings/cline_mcp_settings.json` | `~/.cline/rules/palace.md` | `Documents/Cline/Hooks` (prompt and post-tool recall; Cline can't continue after a task, so no save nudge). Your own hook scripts are never overwritten. |
| Zed | `zed` | Zed `settings.json` (`context_servers`) | Zed's global `AGENTS.md` | None. Zed's agent has no hooks; external agents in Zed use their own Palace setup. |
| Goose | `goose` | Goose `config.yaml` (`extensions`) | Goose `.goosehints` | `~/.agents/plugins/palace` (save nudge only; Goose hooks can't inject context; needs `sh` on Windows) |
| Windsurf | `windsurf` | `~/.codeium/windsurf/mcp_config.json` | `~/.codeium/windsurf/memories/global_rules.md` | None. Cascade hooks can't inject context. Devin Local reuses the Claude Code hooks. |
| Antigravity | `antigravity` | `~/.gemini/config/mcp_config.json` | `~/.gemini/config/rules/palace.md` (always on; `~/.gemini/GEMINI.md` is left to Gemini CLI) | None yet. The always-on rule carries the protocol. |
| Claude Desktop | `claude-desktop` | `claude_desktop_config.json` | `~/.claude/CLAUDE.md` | None. Add the [Claude Chat instructions](#claude-chat) instead. |

Rule files are written as a managed block. Your existing content is kept.

```bash
palace install --client claude                       # one client only
palace install --scope project --path ./my-project   # project-level rule files
palace install --no-rule                             # MCP wiring only, no rule
palace install --dry-run                             # preview the changes
palace uninstall                                     # undo everything
```

With `--scope project`, rules go to `<project>/CLAUDE.md`, `<project>/AGENTS.md`
(Codex, OpenCode, Cline, Zed and Goose), `<project>/GEMINI.md`, `<project>/.github/copilot-instructions.md`,
`<project>/.windsurf/rules/palace.md`, `<project>/.agents/rules/palace.md`
(Antigravity), and `<project>/.cursor/rules/palace.mdc`.
Cursor, VS Code, Antigravity and OpenCode also get a project MCP config
(`.cursor/mcp.json`, `.vscode/mcp.json`, `.agents/mcp_config.json`, `opencode.json`).

<details>
<summary>Manual MCP config</summary>

Any MCP client can run Palace as a stdio server with `palace mcp`.

JSON clients (Claude Code, Cursor, Claude Desktop):

```json
{
  "mcpServers": {
    "palace": { "command": "palace", "args": ["mcp"] }
  }
}
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.palace]
command = "palace"
args = ["mcp"]
```

Claude Code CLI:

```bash
claude mcp add palace -- palace mcp
```

</details>

### Claude Chat

Chat in the Claude desktop app has no hooks and doesn't read `CLAUDE.md`, so
Claude can have the Palace tools and still not use them until you ask. A short
note in your Claude instructions tells it when to use them:

1. Connect Palace to the desktop app (macOS or Windows), then fully quit and
   reopen it:

   ```bash
   palace install --client claude-desktop
   ```

2. In Claude, open **Settings → Your Claude → Instructions**, paste this and
   save:

   ```text
   Palace is my long-term memory, available through the palace_* tools. If they
   are listed by name only, load them with tool search first.
   - Before your first answer in a chat about my work, projects, people, plans or
     past decisions, call palace_session_context (agent_name "claude-chat") and
     palace_search with the topic. Do this without being asked.
   - Search Palace before saying you don't know something about me or my history.
   - When I make a decision or state a preference, save it with palace_remember.
   - After substantial work, call palace_diary_write with a short summary.
   - If the palace_* tools are not available, say so once and carry on.
   ```

3. Start a new chat and ask about something Palace already holds, such as
   "What did we decide about the database schema?" Claude should call
   `palace_search` before it answers.

`palace install` can't do step 2 for you: the instructions are stored in your
Claude account, not in a file on your machine. Palace itself runs on your
computer, so the tools are only available while the desktop app can reach it.

### MCP prompts

Claude Desktop cannot run hooks, so the server offers two prompts in its
prompt picker:

| Prompt | What it does |
|---|---|
| `continue-session` | Loads warm-start context so the agent picks up where you left off |
| `save-session` | Saves the session to memory so it carries over next time |

### Profiles

A profile changes the agent rule, the protocol text, and which rooms
`palace init` looks for:

| Profile | For | Typical rooms |
|---|---|---|
| `coding` (default) | Software projects | frontend, backend, testing, docs, config |
| `creative` | Worldbuilding, D&D, fiction | characters, places, lore, factions, timeline |
| `personal` | Coaching, caregiving, household, client notes | people, health, finances, home, schedule |

```bash
palace install --profile creative
```

The profile is saved to `~/.palace/config.json`. Set `PALACE_PROFILE` to
override it for one process.

### Remote mode (shared team memory)

By default, `palace mcp` serves your local palace. Remote mode turns it into a
stdio-to-HTTP bridge to a shared [Palace Server](https://palacememory.com/?utm_source=github&utm_medium=readme&utm_campaign=remote_mode),
the commercial, self-hosted team edition. Client registrations do not change.

```bash
palace remote set --endpoint https://palace.yourco.com   # prompts for the ps_… API key
palace remote on
palace remote test      # runs the MCP handshake and reports the tool count
palace remote status    # mode, endpoint, masked key
palace local            # back to the local palace
```

<p align="center">
  <a href="docs/images/palace-handoff-demo.mp4">
    <img src="docs/images/palace-handoff-demo.gif" alt="90-second shared-memory handoff: Dev B asks what was already ruled out on this ticket, and Palace answers with the source" width="100%">
  </a>
</p>

Try this with one teammate and one ticket. Give both agents access to the
same investigation on your own infrastructure. The team trial includes 10
seats for 60 days, with no credit card:
[Start the team trial](https://palacememory.com/trial?utm_source=github&utm_medium=readme&utm_campaign=trial_60d&utm_content=remote_mode).

---

## 🧰 CLI reference

Run `palace <command> --help` for every flag.

**Setup**

| Command | What it does |
|---|---|
| `palace install` | Register the MCP server, rules, and hooks with your agents |
| `palace uninstall` | Remove them again |
| `palace doctor` | Check the binary, database, MCP configs, and rules |
| `palace seed-adoption-facts` | Seed knowledge-graph facts that make agent recall measurable |
| `palace feedback` | Open a pre-filled public GitHub discussion to share feedback (`--no-open` prints the link, `--done` pauses the reminder after you posted) |
| `palace report slow-search` | Draft a GitHub issue about the latest search over 1 s: counts, sizes and timings only (`--submit` opens it pre-filled; you post it yourself) |

**Adding memory**

| Command | What it does |
|---|---|
| `palace init <dir>` | Detect rooms and write `palace.yaml` (`--yes` skips prompts, `--auto-mine` mines straight after) |
| `palace mine <dir>` | Chunk, embed, and store project files. Re-runs only process changed files. |
| `palace watch <dir>` | Re-mine changed files automatically as you work |
| `palace mine-convos <dir>` | Ingest chat exports: Claude Code and Codex JSONL, Claude.ai, ChatGPT, Slack |
| `palace sweep <path>` | Store transcript JSONL files as one drawer per message |
| `palace split` | Split concatenated Claude Code transcripts into one file per session |

**Finding memory**

| Command | What it does |
|---|---|
| `palace search <query>` | Hybrid search (`--wing`, `--room`, `--limit`, `--rerank`) |
| `palace wake-up` | Print the L0 identity and L1 essential story |
| `palace status` | Drawer counts by wing and room |
| `palace wings` | Registered wings, with kind, drawer count, and last mined time |
| `palace rename-wing <from> <to>` | Rename a wing, or merge it into an existing wing |
| `palace timeline` | Knowledge-graph facts in time order (`--entity` to filter) |
| `palace gain` | How much your agents use Palace, and what it saves |

**Maintenance**

| Command | What it does |
|---|---|
| `palace export` / `palace import <file>` | Back up or restore drawers as JSON (embeddings are rebuilt on import) |
| `palace prune --older-than-days <n>` | Delete old drawers (`--dry-run` to preview) |
| `palace repair` | Re-embed drawers that are missing vectors (`--mode deleted-text` clears text that releases up to 0.20.20 left in the file after deleting) |
| `palace upgrade-embeddings` | Re-embed everything with the active model (`--refresh-preferences` for preference spans) |
| `palace embeddings …` | List, estimate, migrate to, verify, cut over to, or roll back [embedding models](#embedding-models) |
| `palace migrate [path]` | Import Python MemPalace (default `~/.mempalace`) or another palace database ([migrating](docs/migrating.md)) |
| `palace migrate --claude-mem [path] [--dry-run]` | Import claude-mem's observations and session summaries, or preview it ([migrating](docs/migrating.md#from-claude-mem)) |
| `palace compress` | Compress drawers to the AAAK dialect |

**Servers**

| Command | What it does |
|---|---|
| `palace mcp` | Start the MCP stdio server |
| `palace remote …` / `palace local` | Configure and toggle [remote mode](#remote-mode-shared-team-memory) |
| `palace hook <event> --client <c>` | Hook runner called by the installed hooks |

### Mining a project

```mermaid
flowchart LR
    DIR["📁 Your repo"] --> F["Filter<br/>.gitignore + skip build dirs"]
    F --> C{"Changed since<br/>last mine?"}
    C -- no --> SKIP["Skip"]
    C -- yes --> CH["Chunk + pick room<br/>using palace.yaml"]
    CH --> E["Embed locally<br/>all-MiniLM-L6-v2"]
    E --> DB[("palace.db")]
```

<sub><i>Figure 4. Mining only touches files that changed, so re-running it is cheap.</i></sub>

`palace mine` respects `.gitignore` and skips `.git`, `node_modules`,
`target`, `build`, `dist`, `vendor`, and other build output. It reads common
text and source formats: `md`, `txt`, `rs`, `py`, `js`, `ts`, `tsx`, `go`,
`java`, `rb`, `sh`, `sql`, `json`, `yaml`, `toml`, `html`, `css`, `csv`, and
more.

```bash
palace mine ~/my-project \
  --wing my_project            # override the wing name
  --limit 100                  # process at most 100 new or changed files
  --dry-run                    # preview without storing
  --no-gitignore               # ignore .gitignore rules
  --include vendor,third_party # force-include these paths
```

`--limit` runs can be resumed: the next run continues from where the last
one stopped.

### Measuring value with `palace gain`

```bash
palace gain                       # last 30 days
palace gain --project my_project --since 7d
palace gain --history             # recent tool calls
palace gain --json
palace gain --record <query_id> <drawer_id> useful   # or not_useful / wrong_answer
```

```text
palace gain - last 30d (my_project)
  Tool calls         : 412   (sessions: 27)
  Hit rate           : 88%   (search hits 142/162)
  Precision@1        : 92%
  Precision@5        : 95%
  Tokens saved (est) : ~78,400
  Re-index skipped   : 31    (duplicate drawers avoided)
  KG facts recalled  : 56
  Diary recalls      : 8
  Repeat Qs avoided  : 19
  p95 latency        : 41 ms
  Prompt recall      : 230 prompts (96 with past sessions or decisions, 71 code only, 63 nothing found)
```

`Prompt recall` counts what the prompt hook injected, apart from MCP tool
calls. Many "code only" or "nothing found" prompts mean agents work without
the earlier sessions in front of them.

Usage metadata stays in your local `palace.db`. Set `PALACE_GAIN_DISABLED=1`
to turn recording off.

---

## 🧩 MCP tools

<details>
<summary>All 50 tools</summary>

**Status and health**

| Tool | Description |
|---|---|
| `palace_status` | Palace overview: drawer and wing counts, recent sessions (`verbose` adds rooms, protocol text, AAAK spec) |
| `palace_verify` | Check MCP tools, database health, embeddings, and model cache |
| `palace_recall_check` | Run project-memory probes and report expected hits |
| `palace_gain` | Usage gains and savings. Accepts an optional `record` payload for feedback. |
| `palace_memory_report` | Readable inventory: profile, per-wing and per-room counts, recent activity |

**Wings and taxonomy**

| Tool | Description |
|---|---|
| `palace_project_status` | Is this project mined, registered but unmined, or unknown? |
| `palace_mine` | Mine a code repository on demand (after the user agrees) |
| `palace_create_wing` | Declare a topic or project wing |
| `palace_rename_wing` | Rename a wing, or merge it into an existing wing |
| `palace_list_wings` | Registered wings with kind, path, last mined time, and counts |
| `palace_list_rooms` | Rooms within a wing |
| `palace_get_taxonomy` | Full wing → room → count tree |

**Search**

| Tool | Description |
|---|---|
| `palace_search` | Hybrid search with score provenance and source context |
| `palace_preference_search` | Dedicated pass for preference and convention questions |
| `palace_check_duplicate` | Check whether content already exists |

**Drawers**

| Tool | Description |
|---|---|
| `palace_add_drawer` | Store content in a wing and room |
| `palace_remember` | Store a key fact with importance 5 |
| `palace_get_drawer` | Fetch a drawer by id |
| `palace_list_drawers` | List drawers, with optional wing and room filters (`verbose` adds hall, metadata, detected entities) |
| `palace_update_drawer` | Update content and refresh metadata |
| `palace_delete_drawer` / `palace_forget` | Remove a drawer |
| `palace_explain` | Full provenance: who stored it, when, from where, importance |
| `palace_prune` | Remove stale or low-value drawers |
| `palace_export` / `palace_import` | Export or import palace data |
| `palace_upgrade_embeddings` | Re-embed drawers and refresh preference vectors |
| `palace_embeddings` | List models, estimate, and migrate to another embedding model when you ask |

**Knowledge graph**

| Tool | Description |
|---|---|
| `palace_kg_query` | Query an entity's relationships |
| `palace_kg_add` | Add a fact (subject → predicate → object) |
| `palace_kg_invalidate` | Mark a fact as no longer true |
| `palace_kg_timeline` | Facts in time order |
| `palace_kg_stats` | Graph overview |
| `palace_conflicts` | Find stale or contradictory facts |
| `palace_seed_adoption_facts` | Seed adoption and quality-gate facts |

**Graph and tunnels**

| Tool | Description |
|---|---|
| `palace_traverse` | Breadth-first walk from a room |
| `palace_find_tunnels` | Rooms that bridge two wings |
| `palace_create_tunnel` / `palace_list_tunnels` / `palace_delete_tunnel` | Manage stored tunnels |
| `palace_follow_tunnels` | Follow tunnels from a wing and room |
| `palace_graph_stats` | Graph summary |

**Diaries and sessions**

| Tool | Description |
|---|---|
| `palace_diary_write` | Write a diary entry |
| `palace_diary_read` | Read recent entries |
| `palace_diary_search` | Search diaries. `all_agents: true` searches every agent's diary. |
| `palace_session_context` | Warm-start context. Falls back to other agents' recent work on the project. |
| `palace_list_agents` | List agent diaries |

**Internal**

| Tool | Description |
|---|---|
| `palace_get_aaak_spec` | The AAAK compressed-memory dialect spec |
| `palace_hook_settings` | Hook settings |
| `palace_memories_filed_away` | Acknowledgement used by the stop hook |

</details>

---

## 🔧 Configuration

Settings load in this order: environment variables, then
`~/.palace/config.json`, then defaults.

| Env var | Default | Description |
|---|---|---|
| `PALACE_PALACE_PATH` | `~/.palace/palace` | Data directory. The database is `palace.db` inside it. |
| `PALACE_PROFILE` | `coding` | `coding`, `creative`, or `personal` |
| `PALACE_RERANK` | off | `1` turns on the local reranker for every search |
| `PALACE_RERANK_MODEL` | built-in | Override the reranker model |
| `PALACE_ENTITY_LANGUAGES` | `en` | Comma-separated languages for entity detection |
| `PALACE_GAIN_DISABLED` | off | `1` turns off usage recording |
| `PALACE_FEEDBACK_DISABLED` | off | `1` stops the feedback-link hint in `palace_session_context`, and the slow-search hint |
| `PALACE_SLOW_SEARCH_DISABLED` | off | `1` stops recording slow searches and the hint to report them |
| `PALACE_SLOW_SEARCH_MS` | `1000` | Search time (after the model is loaded) above which a search counts as slow |
| `PALACE_PROJECT` | auto | Project name used for gain attribution when a call names no `project_path` or project wing |
| `PALACE_SOURCE_DIR` | `~/Desktop/transcripts` | Default source for `palace split` |
| `PALACE_MINE_TRACE` | off | `1` prints per-stage mining timings |
| `PALACE_BUSY_TIMEOUT_MS` | `10000` | How long to wait, in milliseconds, for another palace process that is writing to the database. `0` turns waiting off (fail at once); it does not mean "no limit" |
| `PALACE_MCP_MODE` | `local` | `local` or `remote` |
| `PALACE_SESSION_HOOKS` | off | `1` makes the MCP server send a short note instead of the full protocol. The Claude Code plugin sets it because its session-start hook sends the protocol. Ignored in remote mode |
| `PALACE_EMBEDDING_MODEL` | `minilm-l6-v2-q8` | Embedding model for new palaces (see [embedding models](#embedding-models)) |
| `PALACE_EMBEDDING_LATENCY_BUDGET_MS` | 2x current p95 | Query-latency budget for `palace embeddings verify` |
| `PALACE_EMBED_THREADS` | all cores | ONNX threads used for embedding |
| `PALACE_REMOTE_ENDPOINT` | none | Palace Server URL (host, base URL, or full `/mcp` URL) |
| `PALACE_API_KEY` | none | Palace Server API key (`ps_…`) |

`config.json` takes the same settings as keys: `palace_path`, `profile`,
`entity_languages`, `topic_wings`, `people_map`, `mcp_mode`,
`remote_endpoint`, `remote_api_key`, `embedding_model`,
`embedding_latency_budget_ms`. Palace writes this file with owner-only
`0600` permissions.

### `palace.yaml` (per project)

`palace init` creates this file. Edit it to tune how files map to rooms:

```yaml
wing: my_project
rooms:
  - name: backend
    description: Server and API code
    keywords: [api, server, routes, models]
  - name: frontend
    description: UI components
    keywords: [ui, components, pages, views]
  - name: general
    description: Everything else
    keywords: []
```

---

## 📊 Benchmarks

### Coding-agent memory eval

A fixture of realistic project memories (decisions, past failures, commands,
conventions, preferences, current direction) with 51 questions such as:

- why did we choose bundled sqlite?
- how did we fix the migration test failure last time?
- what clippy command should I run?

```bash
cargo test --test coding_agent_eval -- --nocapture
```

The test reports `recall@1` and `recall@5`, and fails if retrieval drops below
a fixed threshold. It answers the question that matters: can a coding agent
find the right project context when it needs it?

**This eval is not tuned.** The ranker used to carry a handful of phrases
taken from the eval's own questions (such as "explain themselves", "proof
priority" and "release theme"); they are gone, and these are the scores
without them:

| Mode | R@1 / R@5 |
|---|---:|
| Keyword-only (this test) | 0.804 / 0.961 |
| `minilm-l6-v2` | 0.882 / 1.000 |
| `minilm-l6-v2-q8` | 0.882 / 1.000 |

With the phrases the eval scored 0.863 keyword-only and 0.902 with
`minilm-l6-v2-q8`: they bought three questions and one question of the 51,
and nothing outside this eval.

### Embedding model bake-off

`tests/embedding_bakeoff.rs` scores every [embedding model](#embedding-models)
on this eval with embedded drawers, and on 200 known-item probes from a real
palace. It also measures indexing throughput and query latency. Each probe is
an inner sentence of a drawer with about 30% of its words dropped.

```bash
PALACE_RUN_BAKEOFF=1 PALACE_BAKEOFF_DB=~/.palace/palace/palace.db \
  cargo test --release --test embedding_bakeoff -- --nocapture
```

| Model | Coding eval R@1 / R@5 | Palace probes R@1 / R@5 | Indexing | Query p95 |
|---|---:|---:|---:|---:|
| `minilm-l6-v2-q8` (default) | **0.882** / 1.000 | 0.890 / 0.985 | **152 drawers/s** | **2.0 ms** |
| `minilm-l6-v2` | **0.882** / 1.000 | 0.900 / 0.985 | 128 drawers/s | 2.4 ms |
| `bge-small` | 0.843 / 1.000 | **0.920** / 0.985 | 59 drawers/s | 6.7 ms |
| `bge-small-q8` | 0.843 / 1.000 | 0.915 / 0.985 | 69 drawers/s | 5.7 ms |
| `bge-base-q8` | 0.843 / 1.000 | 0.915 / 0.985 | 37 drawers/s | 6.8 ms |

Hybrid recall, 400 drawers sampled from a palace of about 14,300 drawers,
Windows, 16 threads, measured 29 Nov 2026. The probes are sampled from a live
palace, so they shift a little as it grows. int8 models embed one text per call: their activation scales
cover the whole batch, so batching would make a text's vector depend on its
neighbours. On this palace's drawers q8 indexed about 1.2x faster than fp32;
on the longer drawers of the synthetic speed corpus it was about 1.7x faster
(October). BGE ranks best with a 0.5 cosine floor and an even cosine/BM25
split, which its registry entry carries. A model ships as non-experimental
only if it matches MiniLM on the coding-agent eval, so the BGE models stay
experimental for now. On real-palace probes they are slightly ahead at R@1
(3 to 6 more of the 200 probes) and index about half as fast. `verify`
measures the same thing on your own palace before it switches.

### LongMemEval

Retrieval recall on LongMemEval `s_cleaned`: 470 evaluated questions, each
over a haystack of about 50 sessions and 115k tokens. The 30 abstention
questions are excluded, as is standard.

| Configuration | Model | R@1 | R@5 | R@10 |
|---|---|---:|---:|---:|
| `oracle` split (sanity check) | `minilm-l6-v2` | 1.000 | 1.000 | 1.000 |
| One drawer per session (October) | `minilm-l6-v2` | 0.896 | 0.981 | 0.991 |
| One drawer per session (October) | `minilm-l6-v2-q8` | 0.898 | 0.981 | 0.991 |
| **Exchange pairs**, as Palace mines chats | `minilm-l6-v2-q8` (default) | 0.913 | 0.987 | **0.996** |
| **Exchange pairs**, as Palace mines chats | `leaf-mt-q8` (optional) | **0.926** | **0.991** | 0.994 |

No re-ranker and no LLM in any row. At R@5 `leaf-mt-q8` finds 466 of the 470
and MiniLM 464, a gap too small to be statistically significant.

The exchange-pair rows are how Palace actually stores conversations: each
session goes through the same normaliser and chunker as `palace mine-convos`
(one chunk per user turn and its reply), and a session ranks by
its best chunk. The per-session rows are the usual LongMemEval granularity,
for comparison with other systems. The MiniLM exchange-pair row is from 29 Nov
2026; its R@1 was 0.915 before a November chunking fix moved one temporal
question to second place. The `leaf-mt-q8` row is from December, an offline
replay of the same ranking that reproduces the MiniLM row exactly.

[docs/benchmarks.md](docs/benchmarks.md) has the full results: LongMemEval
`s_cleaned` and `m_cleaned` with `recall_all` and evidence-turn recall,
LoCoMo, and BEAM at 100K, 500K and 1M tokens.

<details>
<summary>Method and per-type results</summary>

- **Granularity:** as in each row. Nothing is filtered, summarised, or
  extracted by an LLM; user and assistant turns are stored together.
- **Embedder:** MiniLM-L6-v2 (384-dim, ONNX, full precision or int8) or
  mdbr-leaf-mt (768-dim, ONNX, int8), 512-token cap, local.
- **Retrieval:** Palace's normal hybrid search (BM25 fused with cosine plus the
  ranking boosts), top-K 10. Each question is asked on its own
  `question_date`, and each drawer is dated by its session, so relative
  dates ("two weeks ago") resolve as they would in a live palace.
- **No LLM and no re-ranker at any stage**, and neither model needs a GPU.
- **Tuning:** nothing in the MiniLM rows was tuned on `s_cleaned`: the one
  ranking weight chosen on LongMemEval data (how much a session's other
  matching chunks count) was picked on the `m_cleaned` split together with
  probes from a real palace, then frozen before this run. `leaf-mt-q8`'s
  cosine floor and weights were picked on half of the `s_cleaned` and
  `m_cleaned` questions. On the other 231 `s_cleaned` questions it finds 231
  at R@5 and MiniLM 229.
- **Metric:** `recall_any@K` at session granularity. The five drawers behind
  R@5 hold about 1,700 tokens between them, 1.3% of the haystack.
  [docs/benchmarks.md](docs/benchmarks.md) also reports `recall_all@K`, where
  every gold session has to be in the top K.
- **Hardware:** Windows, 16 threads.

| Question type | Per session, `minilm-l6-v2` R@1 / R@5 (October) | Exchange pairs, `q8` R@1 / R@5 |
|---|---:|---:|
| knowledge-update | 0.944 / 1.000 | 0.958 / 1.000 |
| multi-session | 0.909 / 0.983 | 0.909 / 0.992 |
| single-session-assistant | 1.000 / 1.000 | 1.000 / 1.000 |
| single-session-preference | 0.633 / 0.867 | 0.767 / 0.933 |
| single-session-user | 0.922 / 1.000 | 0.984 / 1.000 |
| temporal-reasoning | 0.858 / 0.976 | 0.850 / 0.976 |

The `oracle` split only contains the gold sessions, so it checks the pipeline
rather than measuring retrieval. Preference questions are the weakest
category, because "I prefer…" sentences rarely share keywords with the
question. Ranking now favours drawers from the time a question points at
("10 days ago", "last Tuesday", "in the past month"), but the three
remaining temporal misses with exchange pairs lose on topic, not on date:
the gold chunk scores below unrelated ones from the same days.

The previous release scored 0.906 / 0.985 / 0.994 with exchange pairs and
0.891 / 0.979 / 0.991 per session (`q8`). Date-aware ranking, weighting a
session by its other matching chunks, and no longer reading "should I" as a
convention question account for the difference.

</details>

---

## 🔒 Privacy and data

- **Everything is local by default.** One SQLite file at
  `~/.palace/palace/palace.db`. Embeddings are computed on your CPU.
- **Network access** is limited to the one-time model download from Hugging
  Face, and to your own Palace Server if you turn on remote mode.
- **No telemetry.** `palace gain` statistics are written to your local
  database only.
- **Feedback is something you post, never something Palace sends.** After 5
  MCP sessions, `palace_session_context` includes a link your agent may
  mention once, after its current task. The link opens a public
  [GitHub discussion](https://github.com/AncientiCe/palace-rs/discussions/categories/feedback)
  pre-filled with your Palace version, OS, client name, and profile. You can
  edit it before posting, or ignore it. `palace feedback` opens the same page.
  Palace can't see whether you posted, so running `palace feedback` (or
  `palace feedback --done` once you have) pauses the hint for 30 days.
  Otherwise it returns after another 5 sessions, at most once a week, and
  after 3 unanswered hints at most once a month. Set
  `PALACE_FEEDBACK_DISABLED=1` to never see the hint.
- **Slow-search reports are drafts you post yourself.** When a search takes
  over 1 second (after the model is loaded), Palace keeps that measurement
  locally. Once 3 searches have been slow within 7 days, and at most once a
  week, it suggests `palace report slow-search`. That prints a draft issue with your Palace
  version, OS, embedding model, drawer, wing and room counts, database size
  and the search's timings. It never includes queries, memory text, wing or
  room names, or paths. `--submit` opens it as a pre-filled GitHub issue that
  you read and post. Set `PALACE_SLOW_SEARCH_DISABLED=1` to turn it off.
- **Back up** with `palace export`, or copy `palace.db`.
- **Delete** a single memory with `palace_forget`, or everything by removing
  `~/.palace`. Deleted text is overwritten in `palace.db` and its log, not just
  hidden from search. Copies you made earlier (exports, backups of
  `palace.db`) still contain it.

Palace stores whatever you mine. Exclude secrets with `.gitignore` before you
mine a repository.

---

## 🩺 Troubleshooting

| Problem | Fix |
|---|---|
| The agent never calls Palace | Run `palace doctor`, then fully restart the agent app. In the Codex CLI, run `/hooks` once to trust the hooks. |
| Claude Chat only uses Palace when asked | Add the [Claude Chat instructions](#claude-chat) to your Claude settings, then start a new chat. |
| `palace: command not found` | Open a new terminal so `PATH` picks up the install directory, or run `palace doctor` with the full path. |
| No search results | Check `palace status`. If the project has no drawers, run `palace init <dir> --yes --auto-mine`. |
| Results are out of date | Run `palace mine <dir>` again (only changed files are processed), or keep `palace watch <dir>` running. |
| Model download fails | Check that `huggingface.co` is reachable, then retry. The model is cached after the first successful download. |
| Searches feel slow on first run | The first call loads the ONNX model. Later calls in the same session are fast. |
| Some drawers have no vectors | `palace repair` |

---

## ❓ FAQ

<details>
<summary><b>Do I have to tell my agent to use it?</b></summary>

No. After `palace install`, hooks inject relevant memory at session start, when
you send a prompt, and while the agent reads code. The installed rule tells the
agent to search memory before answering history questions and to save what it
learned afterwards. Claude Chat has no hooks, so it needs a
[one-time setup](#claude-chat).

</details>

<details>
<summary><b>How is this different from CLAUDE.md or AGENTS.md?</b></summary>

Those files are instructions you write and maintain by hand, and every line is
loaded into every session. Palace is searchable memory that grows as you work:
only the parts relevant to the current question are recalled, and the same
memory is shared by Claude Code, Codex, Cursor, and Claude Desktop. Keep using
instruction files for rules; use Palace for history.

</details>

<details>
<summary><b>Does it send my data anywhere?</b></summary>

No. Storage, embeddings, and search all run locally. The only network calls
are the one-time model download from Hugging Face and, if you turn it on,
your own Palace Server in remote mode. See [Privacy and data](#-privacy-and-data).

</details>

<details>
<summary><b>Will it slow my agent down?</b></summary>

Searches typically take tens of milliseconds (`palace gain` shows your real
p50 and p95). The first call in a session loads the embedding model. Hooks fail
open, so a missing or broken palace never blocks the agent.

</details>

<details>
<summary><b>What happens when a memory goes out of date?</b></summary>

Re-running `palace mine` updates changed files. For facts, agents call
`palace_kg_invalidate` and add the new fact, so the timeline keeps both.
`palace_conflicts` flags facts that look stale or contradictory, and
`palace_forget` or `palace prune` removes drawers you no longer want.

</details>

<details>
<summary><b>Can my whole team share one memory?</b></summary>

Different agents on one machine already share it: a Codex session can pick up
a Claude Code session's diary. For a team, [remote mode](#remote-mode-shared-team-memory)
points every `palace mcp` at a shared, self-hosted Palace Server.

</details>

<details>
<summary><b>Is it only for code?</b></summary>

No. The `creative` and `personal` [profiles](#profiles) tune Palace for
worldbuilding, fiction, coaching, caregiving, and household notes. Palace
reads Markdown and text files, so Claude Desktop users can install the MCPB
bundle and start without writing code.

</details>

---

## 📚 Using Palace as a library

Palace is also a Rust crate, [`palace-rs`](https://crates.io/crates/palace-rs),
imported as `palace` ([API docs](https://docs.rs/palace-rs)):

```toml
[dependencies]
palace-rs = { version = "0.20", default-features = false }
```

```rust
use palace::{db, knowledge_graph, store};

let conn = db::open_in_memory()?;
store::add_drawer(&conn, "wing_code", "backend",
    "We use SQLite with WAL mode for concurrent reads.",
    None, "architecture.md", 0, "example", 4.0)?;
knowledge_graph::add_triple(&conn, "Palace", "stores_data_in", "SQLite",
    Some("2026-04-01"), None, 1.0, None, None)?;
```

`default-features = false` leaves out the CLI dependencies. For the full
example, see [`examples/basic_usage.rs`](examples/basic_usage.rs)
(`cargo run --example basic_usage`). `palace::palace::Palace::search_with_provenance` returns
the same score details as the MCP tools.

### Encryption at rest

Off by default, and only in the crate: the `palace` command and MCP server do
not open encrypted palaces. Turn on the `encryption` feature and pass a 256-bit
key from your own key store:

```toml
palace-rs = { version = "0.20", default-features = false, features = ["encryption"] }
```

```toml
# .cargo/config.toml of your app, required by the feature
[env]
LIBSQLITE3_FLAGS = "-DSQLCIPHER_CRYPTO_CUSTOM=aws_lc_sqlcipher_setup"
```

```rust
use palace::{encryption::EncryptionKey, palace::PalaceBuilder};

let palace = PalaceBuilder::new()
    .encryption_key(EncryptionKey::from_bytes(key))
    .build()?;
```

SQLCipher encrypts the whole file and its log with AES-256: text, embeddings,
keyword index and knowledge graph. A wrong key or a changed page is refused,
and Palace never falls back to an unencrypted file. `encryption::copy_palace`
turns encryption on or off for an existing palace, or changes its key.

It protects a stolen, copied or backed-up file. It does not limit what your app
shows to an AI agent, and code that can read the key can read the palace, so
keep the key out of environment variables and files. `config.json`,
`identity.txt` and exports are not encrypted. With this feature, a few words of
a deleted memory can stay in the file, readable only with the key if the palace
is encrypted; `db::purge_deleted_text` rewrites the file without them. A lost
key means lost memories.

---

## 🧪 Development

```bash
cargo fmt
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo audit
```

Tests use in-memory SQLite, and only tests that need the embedding model load
it. See [CONTRIBUTING.md](CONTRIBUTING.md),
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), [SECURITY.md](SECURITY.md), and
[CHANGELOG.md](CHANGELOG.md).

---

## 🚚 Coming from another memory tool

**claude-mem:** `palace migrate --claude-mem` imports its observations and
session summaries with their dates and projects. Add `--dry-run` to see what it
would add first. They are filed as AI-written summaries, apart from your
verbatim memories.

**Python MemPalace:** `palace migrate` imports drawers, diaries, the knowledge
graph and tunnels.

For other tools, mine the originals. See [docs/migrating.md](docs/migrating.md).

---

## 📜 License

[MIT](LICENSE)
