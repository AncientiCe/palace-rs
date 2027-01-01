# Changelog

All notable changes to `palace-rs` are documented here.

This Rust implementation uses its own `0.x` version track.

## [Unreleased]

## [0.20.26] - 2027-01-01

### Changed

- **First sessions no longer search an empty palace.** While nothing is stored,
  the session-start hook says so and only asks the agent to save a note and the
  facts that go with it, and the prompt hook stops telling it to run the
  start-up calls. The normal protocol returns with the first saved drawer or
  fact. In remote mode nothing changes, because
  the memories are on the server.
- **The Claude Code plugin sends the protocol once.** The session-start hook and
  the MCP server both sent the full text. The plugin's server now sends a short
  note instead, which also covers subagents. Every other setup still gets the
  full text from the server.

### Fixed

- **The session-start hook follows your profile.** It always sent the coding
  protocol, even with the `creative` or `personal` profile.

## [0.20.25] - 2027-01-01

### Fixed

- **Facts about the project you name come first.** Searching for "palace-rs
  latest release" could list another project's release first, because short
  parts of a name such as "rs" are ignored. Facts about a joined name in the
  question, such as `palace-rs`, now lead the list. Only the list of facts
  changes; other search results stay the same.

## [0.20.24] - 2027-01-01

### Fixed

- **Search now finds facts.** `palace_search` and `palace search` only looked at
  drawers, so something saved only with `palace_kg_add` stayed hidden unless you
  asked `palace_kg_query` for its exact subject. Both now also return up to three
  current facts that share words with the question. Ended facts are left out.
  The library's `search_memories` functions are unchanged; apps that embed the
  crate can call `knowledge_graph::search_current`.

## [0.20.23] - 2026-12-29

### Changed

- **Release binaries are built and published without third-party GitHub
  Actions.** The release workflow now uses GitHub's own `gh` and the
  preinstalled `rustup`, and the build jobs can no longer write to the
  repository or its releases.

### Fixed

- **`palace migrate --claude-mem` now accepts a path.** `palace migrate
  --claude-mem /path/to/claude-mem` was refused; it now imports from that
  directory or database file. Without a path it still reads
  `$CLAUDE_MEM_DATA_DIR`, or `~/.claude-mem`.

## [0.20.22] - 2026-12-28

### Added

- **Encrypted palaces for apps that embed the crate.** The new optional
  `encryption` feature keeps the whole palace file encrypted with a key your
  app supplies: `PalaceBuilder::encryption_key`, or `encryption::open`.
  `encryption::copy_palace` turns encryption on or off for an existing palace,
  or changes its key, by writing a new file. The `palace` command and MCP
  server are unchanged and do not open encrypted palaces. See "Using Palace as
  a library" in the README.

### Fixed

- **Starting several clients on a new palace no longer fails with "database is
  locked".** When they created the file at the same moment, some gave up at
  once instead of waiting.

## [0.20.21] - 2026-12-28

### Fixed

- **Deleted memories can no longer be read from the palace file.**
  `palace_forget`, `palace_delete_drawer`, `palace_update_drawer` and
  `palace prune` removed text from search, but it stayed readable in
  `palace.db` and its log. It is now overwritten. The first delete after
  upgrading also clears what earlier releases left behind, which rewrites the
  file once (about 1.5 seconds for a 236 MB palace). To do that without
  deleting anything, run `palace repair --mode deleted-text`. Restart your
  agents after upgrading, because a server from an earlier release still
  deletes the old way. Exports and backups made earlier are not changed.

## [0.20.20] - 2026-12-24

### Fixed

- **No more crash when a pipe closes early.** `palace status | head`, and any
  other command whose reader stops before the end, panicked with "failed
  printing to stdout". The rest of the output is now dropped and the command
  finishes its work.

## [0.20.19] - 2026-12-24

### Added

- **Import from claude-mem.** `palace migrate --claude-mem` reads claude-mem's
  SQLite database (read-only) and files its observations and session summaries
  with their original dates, in the wing of the project they belong to.
  `--dry-run` shows what would be added without writing. Running it again adds
  only new entries. Imported entries are marked as AI-written summaries (room
  `claude_mem_summaries`) and never count as preferences you stated. See
  [docs/migrating.md](docs/migrating.md#from-claude-mem).
- **The Claude Code plugin folder has its own README and license.** The README
  explains what each hook does and what stays on your computer, and
  `plugin.json` links to the documentation, support and privacy sections.

## [0.20.18] - 2026-12-22

### Added

- **Optional embedding model `leaf-mt-q8` (MongoDB mdbr-leaf-mt, int8).** It
  runs on CPU at MiniLM's speed and ranks with its own settings (cosine floor
  0.33, cosine weight 0.75, BM25 0.25). It finds more sessions than MiniLM on
  LongMemEval M and LoCoMo, and is level on BEAM sessions. On BEAM it returns
  about 2 points fewer evidence turns within 8,000 tokens. MiniLM stays the
  default. Vectors have 768 dimensions, so they take twice the space. Switch a
  palace with `palace embeddings migrate leaf-mt-q8`. Verify may stop the
  switch: on a copy of a real palace leaf-mt scored 0.675 at recall@5 on the
  probes and MiniLM 0.690. `palace embeddings cutover --force` switches anyway.

### Fixed

- **Finer cosine scores for models with a floor.** Cosine is now rounded after
  it is rescaled from the model's floor, not before. This can reorder
  near-ties for the BGE models and `qwen3-0.6b`. MiniLM's floor is 0, so its
  ranking does not change.

## [0.20.17] - 2026-12-21

### Added

- **Optional embedding model `qwen3-0.6b` (Qwen3-Embedding-0.6B, fp32).** It
  ranks with its own settings (cosine floor 0.26, cosine weight 0.80, BM25
  0.20) and beats MiniLM on LongMemEval M, LoCoMo and BEAM 500K/1M/10M while
  tying it on LongMemEval S. MiniLM stays the default: Qwen3 is a 2.4 GB
  download and needs a GPU to index. Switch a palace with
  `palace embeddings migrate qwen3-0.6b`, or ask your agent to.
- **GPU embedding on Windows (`PALACE_EMBED_GPU=<adapter>`).** Decoder
  models run through DirectML with the input shape locked to one text of 512
  tokens, which keeps queries near 30 ms instead of ~170 ms. If the GPU
  cannot be used, Palace logs a warning and embeds on CPU.
- **Decoder embedders and BPE tokenizers.** The embedder reads byte-level
  BPE `tokenizer.json` files (checked against Hugging Face `tokenizers` on
  40,012 texts), feeds decoder exports their position ids and empty KV
  cache, and pools the last token.

### Security

- **`serde_json` 1.0.157 ([RUSTSEC-2026-0649], [RUSTSEC-2026-0650]).**
  `serde_json` 1.0.154 skips JSON validation when deserializing a `RawValue`
  from a map, and parsing a `Value` from untrusted input can overflow the
  stack.
- **`serde` 1.0.230.** `serde`, `serde_core` and `serde_derive` 1.0.229 were
  yanked from crates.io, which failed `cargo audit --deny warnings`.

[RUSTSEC-2026-0649]: https://rustsec.org/advisories/RUSTSEC-2026-0649
[RUSTSEC-2026-0650]: https://rustsec.org/advisories/RUSTSEC-2026-0650

### Changed

- **`rusqlite` 0.44.** The bundled SQLite moves to 3.55.0. If you use
  `palace-rs` as a library and also depend on `rusqlite`, move to 0.44 as
  well: the public API takes `rusqlite::Connection`.

### Fixed

- **Minimum Rust version is stated correctly.** Building from source needs Rust
  1.91, which `notify` 9 requires. `Cargo.toml`, the README and the install
  script said 1.82.
- **Install script messages on unsupported platforms.** On Linux ARM64,
  `scripts/install.sh` now gives the command that works without a checkout,
  `cargo install palace-rs --locked`, instead of `cargo install --path .`. On
  macOS Intel it says the platform is not supported instead of suggesting a
  source build, which fails there too. Neither message mentions "v1" any more.

## [0.20.16] - 2026-12-06

### Changed

- **Search is faster.** Candidate drawers are now read in batches of 500
  instead of one query per drawer, and BM25 no longer joins the drawers table
  when no wing or room filter is set. Results are unchanged (205 probes on a
  16.5k-drawer palace, same top 10 and scores); mean search time drops from
  274 to 227 ms and p95 from 497 to 407 ms.

### Fixed

- **`palace install` keeps a wrapper you put around palace.** If your MCP
  config starts palace through another program, for example a launcher that
  hides the console window Cursor opens for MCP servers on Windows, install
  and upgrades now keep that entry and only update the palace path inside its
  args. Before, every upgrade replaced the entry with a plain `palace mcp`
  and the console window came back. `palace doctor` checks the wrapped path.

## [0.20.15] - 2026-12-04

### Changed

- **The slow-search hint needs 3 slow searches within 7 days.** One search
  over the threshold no longer brings it up, so a one-off spike (a virus scan,
  a disk waking up, a mine running alongside) doesn't ask for a report. Each
  slow measurement is still kept, and the hint still shows at most once a week.
  The hint now says how many searches were slow.

## [0.20.14] - 2026-12-04

### Added

- **Slow searches can be reported.** When a search takes over 1 second
  (timed after the embedding model is loaded, so a cold start doesn't count),
  `palace_search` adds a `slow_search` hint for the agent and `palace search`
  prints one line to stderr, at most once a week. `palace report slow-search`
  prints a draft GitHub issue; `--submit` opens it pre-filled and you post it
  yourself. Palace sends nothing. The report holds the version, OS, embedding
  model, drawer, wing and room counts, database size and per-phase timings,
  never queries, memory text, wing or room names, or paths. Drafting a report
  quiets the hint until the next version. `PALACE_SLOW_SEARCH_DISABLED=1` (or
  `PALACE_FEEDBACK_DISABLED=1`) turns it off; `PALACE_SLOW_SEARCH_MS` moves the
  threshold.

### Fixed

- **Yanked dependency.** `pin-project-lite` moves from the yanked 0.2.17 to
  0.2.19, so `cargo audit --deny warnings` passes again.

## [0.20.13] - 2026-11-29

### Added

- **Wider benchmark results in `docs/benchmarks.md`.** Besides LongMemEval
  `recall_any`, the page now reports `recall_all` (every gold session in the
  top K) for LongMemEval S and M, recall over the drawers a search actually
  returns, and evidence-turn recall: the share of the turns that hold an
  answer found in the first 5 or 10 drawers or within a token budget. New
  sections cover LoCoMo (1,536 questions) and BEAM at 100K, 500K and 1M
  tokens, with results per question type and per memory ability. All figures
  are retrieval only, with no LLM, from runs of the current ranking.

### Changed

- **Claude Code plugin starts palace through a shipped node launcher.** The
  plugin's MCP server and hooks now run `node plugin/scripts/palace.js …`,
  which starts the `palace` binary on PATH with stdio passed through, instead
  of calling `palace` directly. This is the form the Claude plugin directory
  asks for, and it starts the same way on Windows, macOS and Linux. If
  `palace` isn't installed, the hooks stay out of the way and the MCP server
  says how to install it. The plugin manifest now carries a `version` (kept
  equal to the crate version) and an icon.
- **Search returns more of a long conversation's evidence.** A drawer used
  to lose 10% for every higher-ranked drawer of the same conversation, even
  when it said something different, so in a long chat the turns that hold
  an answer were pushed out. Now another part of the same exchange still
  loses the full 10%, and other drawers of the conversation lose it only in
  proportion to how much they repeat a higher one. Evidence turns in the
  first 10 results: LongMemEval S 83% to 86%, LongMemEval M 70% to 72%,
  LoCoMo 68% to 70%, BEAM 1M 33% to 36%. Which conversations come back is
  unchanged. Mined files and filed memories spread as before, so one file
  still can't fill the results. `RankOptions` has a new `spread` field
  (`Spread::Redundancy` by default; `Spread::Source` is the old rule).
- **No more ranking phrases taken from the coding-agent eval.** The ranker
  boosted a handful of phrases copied from that eval's own questions
  ("explain themselves", "proof priority", "release theme", "adding cli" and
  others). They bought one of its 51 questions with embeddings and three
  keyword-only, and nothing anywhere else. Its published scores are now
  untuned: 0.882 / 1.000 with the default model, 0.804 / 0.961 keyword-only.

### Fixed

- **Embedding no longer stalls on very long words.** A drawer holding an
  unbroken string of thousands of characters (a hash, base64 blob or
  minified line) could take hours to embed, because the tokenizer tried
  every substring of it. Like the reference BERT tokenizer, a word over 100
  characters is now one unknown token. Shorter words embed as before.
- **The same search returns the same order every time.** Results with equal
  scores came back in whatever order the candidates were gathered; they are
  now ordered by drawer id.

## [0.20.12] - 2026-11-25

### Changed

- **Feedback hint comes sooner and returns until answered.** The feedback
  link in `palace_session_context` now first appears after 5 MCP sessions
  (was 10). If you don't answer, it returns after another 5 sessions, but
  never more than once a week, and after 3 unanswered hints only once a
  month. Running `palace feedback` counts as an answer and pauses it for 30
  days; the new `palace feedback --done` does the same without opening the
  page, for when you posted from the link. `PALACE_FEEDBACK_DISABLED=1`
  still turns it off.

## [0.20.11] - 2026-11-24

### Changed

- **Neutral wording for recalled preferences.** The session-start block now
  reads "Recalled preferences from Palace `general/preferences`" and presents
  the entries as preferences the user stated earlier. It no longer claims they
  override harness or tool defaults, and the protocol text no longer says so
  either. Rules that must always win belong in the client's own instruction
  files (`CLAUDE.md`, `AGENTS.md`).

## [0.20.10] - 2026-11-23

### Added

- **Antigravity.** `palace install --client antigravity` registers the MCP
  server in `~/.gemini/config/mcp_config.json` and writes an always-on rule to
  `~/.gemini/config/rules/palace.md`. It keeps out of `~/.gemini/GEMINI.md`,
  which Gemini CLI owns. `--client all` includes Antigravity only when
  `~/.gemini/config` or `~/.gemini/antigravity` exists, so a Gemini-CLI-only
  machine is left alone. With `--scope project` it writes
  `.agents/mcp_config.json` and `.agents/rules/palace.md`. No hooks yet.
- **Claude Code plugin.** The repository is now a Claude Code plugin
  marketplace: `/plugin marketplace add AncientiCe/palace-rs`, then
  `/plugin install palace@palace-rs`. The plugin registers the `palace mcp`
  server and the same four hooks `palace install` writes, and needs the
  `palace` binary on `PATH`. While it is enabled, `palace install` keeps only
  the Claude Code rule and removes its own MCP entry and hooks, `palace doctor`
  reports Claude Code as configured by the plugin, and hooks from an earlier
  install stay silent so each event runs once. Calls to the plugin's tools
  (`mcp__plugin_palace_palace__*`) count as Palace use for the per-session
  reminders.

## [0.20.9] - 2026-11-23

### Security

- **`cookie` 0.18.3 ([RUSTSEC-2026-0594]).** `cookie` 0.18.1, pulled in by
  `ureq` through `cookie_store`, can repeat private-cookie nonces in processes
  that fork.

[RUSTSEC-2026-0594]: https://rustsec.org/advisories/RUSTSEC-2026-0594

### Fixed

- **The OpenCode plugin now loads in OpenCode V2.** V2 rejected the plugin
  written by `palace install --client opencode` because it had no default
  export, so V2 users got the MCP tools but no automatic recall. The plugin
  now default-exports `{ id, setup, server }`: V2 calls `setup` (prompt,
  context, tool and idle hooks), V1 1.18.29 and newer calls `server` with the
  same hooks as before. Each hook call now times out after 8 seconds and
  fails open. Rerun `palace install --client opencode` to pick it up.

## [0.20.8] - 2026-11-22

### Fixed

- **Standing rules now reach Claude Code at session start.** Claude Code saves
  hook output over 10,000 characters to a file and injects only a short
  preview, so with a larger `general/preferences` room the standing rules
  never reached the agent. Session-start context now stays under 9,000 bytes:
  each rule is shortened to 300 characters (read the full text with
  `palace_get_drawer`), at most 20 rules are injected (rules filed with
  `palace_remember` no longer bypass the cap), the protocol drops to a short
  form when space is tight, and a closing line counts any rules left out and
  points at `palace_preference_search`.
- **Rules for other projects stay out.** A standing rule whose opening names
  another registered project wing (for example `PREFERENCE (angel-arena, …)`)
  is no longer injected in other repositories. Rules marked for all projects
  are always kept.
- **Session-start recall works for renamed wings and differently written
  paths.** Recall looked up the wing from the folder name instead of the
  registered wing, and matched diary project paths as exact strings, so a
  diary recorded as `D:\Dev\x` never matched the canonical `\\?\D:\Dev\x`.
  Paths are now compared ignoring the verbatim prefix, slash direction,
  trailing slashes and (on Windows) case. This also fixes the project filter
  in `palace_diary_search` and `palace_session_context`.

## [0.20.7] - 2026-11-22

### Changed

- **Clearer MCP tool descriptions.** 21 tools (the knowledge-graph, tunnel and
  graph tools, `palace_gain`, `palace_recall_check`, `palace_conflicts`,
  `palace_get_drawer`, `palace_update_drawer`, `palace_diary_read`,
  `palace_list_agents`, `palace_hook_settings` and
  `palace_memories_filed_away`) now say when to use them instead of their
  neighbours, what they return or change, and what each parameter means.
- **Dependencies updated.** `jiff` 1.0, `rusqlite` 0.43, `reqwest` 0.13,
  `toml_edit` 0.25 and `directories` 6, plus routine patch updates. No
  behaviour change.

## [0.20.6] - 2026-11-22

### Security

- **`url` 2.5.9 ([RUSTSEC-2026-0592]).** `url` 2.5.8 overflows the stack in
  `Url::origin()` on nested `blob:` URLs.

[RUSTSEC-2026-0592]: https://rustsec.org/advisories/RUSTSEC-2026-0592

### Fixed

- **The Windows installer replaces a palace that is running.** Agents keep
  `palace mcp` running, and Windows locks a running `palace.exe`, so
  `install.ps1` failed to copy the new one. It now moves the running binary
  aside as `palace.old-<time>.exe` and copies the new one in; running agents
  keep the old version until they restart, and the next install deletes the
  moved-aside binaries nothing runs any more.
- **`install.sh` replaces a running palace too.** It copied over the binary,
  which fails on Linux ("Text file busy") and can crash a running palace on
  macOS. It now copies next to it and renames over it.
- **`PALACE_VERSION` takes `0.20.5` as well as `v0.20.5`.** Both installers
  built the download URL from the value as given, so a version without the
  `v` of the release tag got a 404.

## [0.20.5] - 2026-11-20

### Added

- **`palace migrate` imports Python MemPalace.** With no argument it reads
  `~/.mempalace`; it also takes the palace directory or a database file. It
  copies drawers from ChromaDB (`chroma.sqlite3`) or the `sqlite_exact`
  backend, keeping `filed_at`, importance and metadata, moves diary entries
  into `wing_diary__<agent>`, and copies the knowledge graph (expired facts
  included) and `tunnels.json`. Drawers are embedded again with the active
  model, and re-running copies nothing twice. Python is not needed. The
  README's migration section moved to `docs/migrating.md`.

### Fixed

- **Keyword matches rank with their real cosine.** Search computes every
  drawer's cosine, but kept only the closest `max(4 × results, 20)`. A
  keyword match outside those drawers ranked as if its cosine were 0 and
  lost most of its score. It now keeps its real cosine. The scan reads
  drawer ids and vectors only and fetches text just for the closest
  drawers, so a search holds less text than before. On a 12,497-drawer
  palace, 200 known-item probes at 5 results moved from R@1/R@5 0.345/0.545
  to 0.430/0.675, and median search time from 208 to 180 ms. The coding-agent
  eval with vectors loses one near-tie (R@1 0.922 to 0.902); LongMemEval is
  unchanged, since its runner already ranks every drawer.
- **`RankOptions` has two new fields**, `vector_depth` (how many drawers join
  the candidates by cosine; `None` keeps the default) and
  `keyword_match_cosine` (on by default). Code that builds `RankOptions`
  field by field needs `..RankOptions::default()`.
- **`palace gain` no longer files most desktop-app calls under `global`.**
  The Claude desktop app starts `palace mcp` in `/`, and a server started
  from the home directory took the user name as its project, so their calls
  showed up as `global` or as your user name. Each call is now attributed
  from its own arguments first: an explicit `project_path`, else the folder
  of the mined wing it filters on. The server's own project also checks
  `CLAUDE_PROJECT_DIR`, and the home directory counts as no project. Calls
  that name no project stay under `global`. Usage recorded before this
  change keeps its old label.

## [0.20.4] - 2026-11-19

### Added

- **`palace gain` reports what the prompt hook injected.** A new `Prompt
  recall` line counts the prompts the hook searched for and splits them by
  whether recall included a past session or decision, only project files, or
  nothing. The JSON report has the same counts under `prompt_recall`. These
  hook events are kept out of tool calls, sessions and latency.

### Changed

- **Auto-recall keeps a past session among code hits.** The prompt and
  investigation hooks inject the top 3 memories, and in a mined project
  keyword-heavy code chunks often filled all three, pushing out the diary
  entry or decision that records the earlier investigation. When none of
  the three is a recorded memory (diary, `palace_remember`, or a drawer
  without a source file), the best relevant one now takes the last slot.
- **Auto-recall ranks translation and lock files lower.** String tables,
  locale files, lockfiles, snapshots, fixtures and minified bundles repeat a
  project's vocabulary and win keyword matches without explaining anything.
  The hooks now keep 0.85 of their score when ranking what to inject, so the
  code that does the work comes first. Search itself is unchanged.
- **The prompt hook nudges history questions that recall only code.** The
  "search before answering" nudge used to fire only when recall found
  nothing, so a "why does X fail" question that recalled three code chunks
  got no hint that a past session might exist. When recall finds only
  project files for a history question, the hook now adds a line telling
  the agent to call `palace_search` and `palace_diary_search` first. "why
  does", "why is", "went wrong" and "again" now count as history phrasing.

### Fixed

- **"database is locked" while another palace process is writing.** With a
  `palace mine` running, `palace mcp`, the hooks and a second `palace mine`
  or `mine-convos` failed at startup with `backfilling wings registry:
  database is locked`. Opening an up-to-date palace now takes no write lock,
  the wings backfill no longer stops a palace from opening, `mine-convos`
  embeds before it opens its write transaction, and the miners wait for the
  lock instead of failing. The wait is 10 seconds by default; set
  `PALACE_BUSY_TIMEOUT_MS` to change it. When the wait runs out, the error
  names the cause: another palace process holds the database.

## [0.20.3] - 2026-11-18

### Fixed

- **Linux release binaries run on older glibc again.** The x86_64 Linux
  build moved from `ubuntu-latest` to `ubuntu-24.04` and links with GCC 14,
  so the binary needs glibc 2.39 or newer instead of 2.43. It failed to
  start on Debian 13 (glibc 2.41) with "version `GLIBC_2.43' not found".

### Changed

- **No em or en dashes in user-facing text.** CLI output, error messages,
  `palace wake-up` layer headings, MCP tool descriptions and results, hook
  context, and the memory protocol rule now use commas, colons or full stops
  instead. For example, `palace remote test` prints `OK, authenticated, N
  tool(s) available.` and a bad API key reports `HTTP 401 Unauthorized. Check
  the API key (palace remote set).` The rule text changed, so run
  `palace install` again to refresh it in your agents' rule files.

## [0.20.2] - 2026-11-17

### Changed

- **`chrono` is replaced by `jiff`.** `chrono` is unmaintained
  (RUSTSEC-2026-0543) and failed the dependency audit. Stored timestamps keep
  the exact text form they had, so existing palaces need no migration.
  **Breaking for library users:** `RankOptions::now`, `TimeTarget::start` and
  `end`, `time_targets`, `time_match` and `feedback::take_due_prompt` take
  `jiff::Timestamp` where they took `chrono::DateTime<Utc>`. The new
  `palace::clock` module holds the timestamp helpers.

## [0.20.1] - 2026-11-17

### Fixed

- **`palace install` resolves the Claude Desktop config from the home
  directory on Windows**, like the other clients, instead of from `%APPDATA%`.
  An install against a custom home no longer touches the real config.
- **Security: `rustix` updated to 1.1.6** for RUSTSEC-2026-0486.

### Changed

- **One source no longer fills the search results.** Each drawer keeps 0.9 of
  its score for every higher-ranked drawer from the same conversation or
  file, so a second source with a slightly weaker match gets a place before
  the first source's third or fourth chunk. A question whose answer is spread
  over several conversations now finds more of them in the top results. A
  source's best drawer keeps its score, so the first result is the same as
  before, as is the order within a source; drawers without a source file are
  left alone. Search results report the amount as `repeat_discount`, and
  `RankOptions::source_decay` sets the share kept (1 turns it off).

## [0.20.0] - 2026-11-10

### Added

- **`palace rename-wing <from> <to>` renames a wing or merges two.** When the
  new name is already a wing, everything filed under the old one moves into
  it: drawers, closets, tunnels and mined-file records. Use it to repair a
  wing that split over spelling, such as `my-proj` beside `my_proj`. Drawer
  ids stay the same, so existing citations still resolve. If the renamed wing
  is a mined project, the `wing:` line in its `palace.yaml` is updated too.
  Agents get the same through the `palace_rename_wing` MCP tool. The change
  cannot be undone.

### Changed

- **Filed memories outrank mined project files for plain questions.** When a
  query is a question in plain words, drawers from mined project files lose
  0.12 from their score, so a memory filed with `palace_remember`, the diary
  or `palace_add_drawer` wins over a file that only shares the question's
  words. A query that names code (an identifier such as `snake_case` or
  `Type::method`, a path, or a file name) ranks as before, and so does the
  order among mined files. Search results report the amount as
  `mined_discount`. On the maintainer's palace this moved the expected memory
  up for 4 of 8 real questions and down for none.
- **`palace_search` responses are smaller.** `source_context` now holds only
  the chunks right before and after a hit, each as `id`, `chunk_index` and
  `text`. It no longer repeats the hit itself, a neighbour that is already a
  hit of the same search, or each neighbour's wing, room, source file and
  timestamps, which are the hit's own. Pass `context: false` to leave the
  neighbours out. Library callers get the same switch through
  `searcher::search_memories_with` and `SearchOptions`.
- **`palace_list_drawers` is compact by default.** Each drawer comes back
  with its id, wing, room, content, source file, author, filing time and
  importance. Pass `verbose: true` for the rest: hall, chunk index, creation
  time, metadata and detected entities.

### Fixed

- **A wing name spelled differently no longer starts a second wing.**
  `palace_remember` and `palace_add_drawer` stored the wing name exactly as
  the agent wrote it, so `my-proj` or `My Proj` became a new wing beside
  `my_proj`, and searches scoped to the real wing missed those memories. A
  write now goes to the wing that exists under the normalized name, and a new
  wing gets a normalized name. A wing that already exists under an
  unnormalized name keeps receiving writes to that exact name.
- **Auto-recall no longer hands the Palace protocol back to the agent.** A
  mined rules file such as `CLAUDE.md` holds a copy of the protocol, and the
  recall hooks could surface it as a memory when a search named Palace tools.
  Mined drawers that name three or more protocol tools are now left out of
  hook recall. Memories you filed about those tools are still recalled.
- **Status words and labels are no longer saved as entities.** Entity
  detection treated any capitalized word as a name, so drawers collected
  entries such as "DONE", "Still" and "Yes", and line labels such as
  "Decision:" became people. Common words are now skipped in any case,
  dropped from the ends of a two-word name ("Check Windows" gives
  "Windows"), and a word that starts a sentence is skipped when the same
  text also writes it in lower case. Drawers already filed keep their entity
  list until their content is updated.

### Security

- **`openssl` updated for RUSTSEC-2026-0463.** The lockfile moves `openssl`
  from 0.10.76 to 0.10.82. Only Linux builds compile the crate, where
  downloads use it for TLS.

## [0.19.4] - 2026-11-09

### Added

- **`palace install` asks for a GitHub star, once.** The first successful
  install on a machine ends with one line linking to the repository. Later
  installs and upgrades don't repeat it.

### Security

- **Bundled SQLite updated for RUSTSEC-2026-0459.** `rusqlite` moves from 0.32
  to 0.41, which bundles a patched SQLite through `libsqlite3-sys` 0.39. If you
  use `palace-rs` as a library and also depend on `rusqlite`, move to 0.41 as
  well: the public API takes `rusqlite::Connection`.

## [0.19.3] - 2026-11-09

### Added

- **Palace is on crates.io.** Depend on it with
  `palace-rs = { version = "0.19", default-features = false }` instead of a
  git dependency. API docs are on [docs.rs](https://docs.rs/palace-rs).
  Every release tag now publishes the crate after all platform builds pass.

## [0.19.2] - 2026-11-09

### Added

- **`palace feedback` opens a pre-filled GitHub discussion.** The page is in
  the public Feedback category and pre-fills your Palace version, OS, client
  name, and profile, which you can edit before posting. Palace sends nothing
  itself.
- **Agents mention the feedback link once in a while.** After 10 MCP
  sessions, `palace_session_context` returns a `feedback` hint with the link,
  then stays quiet for 30 days. Agents are told to mention it once, after the
  current task. Set `PALACE_FEEDBACK_DISABLED=1` to turn it off.

### Fixed

- **`palace mcp` no longer crashes when it exits while the embedding model is
  loading.** A client that closed the connection right after starting, such
  as a script or a health check, could make the process exit with a
  segmentation fault while ONNX Runtime was still building its session. The
  server now waits for the load to finish, up to 60 seconds, before exiting.

## [0.19.1] - 2026-11-02

### Fixed

- **`palace embeddings list` gives current indexing speeds.** The q8 entry
  still claimed about 2x faster indexing than fp32, which stopped being true
  when 0.19.0 made int8 models embed one text per call. The speed notes for
  every model now match the 0.19.0 bake-off.
- **Conversation mining keeps replies past a `---` line.** Exchange chunking
  treated a markdown horizontal rule, common in LLM answers, as the end of the
  reply and dropped everything after it until the next user turn. The rule is
  now skipped and the rest of the reply kept. Run `palace mine-convos --force`
  to re-chunk conversations already mined.
- **Conversation mining keeps text before the first user turn.** A
  conversation that opens with an assistant message, such as a greeting, lost
  that message because it had no user turn to pair with. It is now filed as a
  chunk of its own.
- **Quoted lines in chat exports no longer split exchanges.** A line starting
  with `>` inside an assistant reply, or on a later line of a user message,
  looked like a new user turn, so the reply was cut in two and its second half
  filed under the quote. When a chat export (Claude Code, Codex, Claude.ai,
  ChatGPT, Slack) is turned into a transcript, those lines are now escaped as
  `\>`. Transcripts already written with `>` turns are still read as they are.

## [0.19.0] - 2026-10-29

### Added

- **`palace mine-convos --force` re-mines conversations already filed.** Each
  file's old drawers are replaced with fresh chunks, so conversations mined
  before 0.18.1 can pick up the whole-reply exchange chunking. Without
  `--force`, files already mined are still skipped. Library users get the same
  through `convo_miner::mine_convos_with`.
- **Search understands relative time.** A query such as "what did I buy 10
  days ago?", "last Tuesday", "last week" or "in March" now favours drawers
  created around that time, counted back from when the query is asked. The
  window widens with distance: "yesterday" means about a day, "two months
  ago" about half a month either side. Each result reports the bonus as
  `date_boost`. `ranker::hybrid_search_with` takes `RankOptions` to rank as
  if asked at another moment.
- **A source that matches in several places ranks higher.** Each drawer gets
  a tenth of the score of the best other matching drawer from the same
  conversation or file, so a source with several relevant chunks beats one
  with a single lucky chunk. Order within a source is unchanged, and drawers
  without a source file are never grouped. Results report the bonus as
  `source_boost`; `RankOptions::source_weight` sets the share (0 turns it
  off).

### Changed

- **New palaces start on `minilm-l6-v2-q8`.** The int8 MiniLM matches fp32
  recall on LongMemEval and the coding-agent eval, downloads 23 MB instead of
  90 MB, and indexes faster. Existing palaces keep the model they recorded;
  a palace from before 0.18.0 with no recorded model is on fp32
  `minilm-l6-v2` (now `embedding_models::LEGACY_MODEL_ID`). Nothing switches
  without `palace embeddings migrate`, and `PALACE_EMBEDDING_MODEL` or
  `embedding_model` in `config.json` still choose a new palace's model.
  `embedding_models::DEFAULT_MODEL_ID` is now `minilm-l6-v2-q8` and is the
  first entry of `MODELS`.
- **"Should I ...?" no longer counts as asking about a convention.** Any
  "should" in a query fired the convention boost, so an advice question such
  as "what should I serve for dinner?" lifted drawers that merely say "always"
  or "never". "Should we", "should agents" and other shared-norm phrasing
  still count. Coding-agent eval: MiniLM hybrid R@1 0.902 to 0.922, other
  models and real-palace probes unchanged.

### Fixed

- **int8 models give a text the same vector alone or in a batch.** ONNX
  int8 models scale activations over the whole batch, so a drawer mined with
  others got a vector up to 0.024 cosine away from the one it would get
  alone, and from how its query side is embedded. int8 models
  (`minilm-l6-v2-q8`, `bge-small-q8`, `bge-base-q8`) now embed one text per
  call. Indexing is slower than batched int8 but still faster than fp32 in
  the bake-off. Palaces already on an int8 model keep their vectors until
  `palace upgrade-embeddings` rebuilds them.

## [0.18.2] - 2026-10-27

### Fixed

- **The stop reminder no longer derails Cursor.** Cursor posts a stop hook's
  reply as a new user message. It also runs the hooks in
  `~/.claude/settings.json`, so Palace's save reminder interrupted almost every
  turn. No stop hook replies to Cursor now. `palace install` stops registering
  the Cursor `stop` hook and removes the `palace-stop` entry and scripts left
  by earlier installs.
- **The prompt hook reminds the agent to save instead.** Once a session has
  done real work and saved nothing, each prompt's context carries a one-line
  reminder to call `palace_diary_write` and `palace_kg_add`. In Cursor this
  arrives through the Claude Code prompt hook.
- **Cursor's Palace calls count as Palace use.** Cursor reports them as
  `MCP:palace_*`. The hooks now recognise that form, so a Cursor session that
  used Palace is no longer told "Palace not consulted yet".

## [0.18.1] - 2026-10-25

### Fixed

- **Intent boosts no longer fire on words buried inside other words.** The
  ranker matched query intent terms anywhere in the query, so "latest"
  counted as the command term "test", "know" as "now" and "prefix" as "fix",
  and unrelated drawers got boosted. Terms now have to start at a word
  boundary; inflections such as "fixes" and "preferences" still match.
  LongMemEval `s_cleaned` R@5 goes from 0.977 to 0.979 (one question back in
  the top five, no other hit changes); the coding-agent eval is unchanged.
- **Mined conversations keep the whole assistant reply.** Exchange chunking
  kept only the first 8 lines of each reply and dropped the rest, so long
  answers such as recipes or step-by-step instructions lost everything after
  line 8. Replies are now kept whole; an exchange longer than about 2,000
  characters (the embedder's 512-token window) continues in further chunks
  that each repeat the user turn. Applies to conversations mined from now
  on: files already mined are skipped on re-runs, so their stored chunks
  stay as they were.

## [0.18.0] - 2026-10-23

### Added

- **Switchable embedding models.** `palace embeddings` lists models,
  estimates the cost of switching on this machine (download, time, disk,
  query latency), and migrates a palace to another model:
  `minilm-l6-v2-q8` (int8 MiniLM) and, as experimental, `bge-small`,
  `bge-small-q8` and `bge-base-q8`. `migrate` builds the new vectors in
  resumable batches while search keeps using the current model, verifies
  the new model on 200 known-item probes from the palace, and switches only
  if recall@5 drops by at most 0.01 and p95 query latency stays within
  budget. The old vectors stay until `cleanup`, so `rollback` is instant
  and byte-identical. Nothing migrates on its own: you run `migrate`, or
  ask your agent to through the MCP tool `palace_embeddings`, which runs
  the same steps in the background of the server.
- **`embedding_model` setting** (`PALACE_EMBEDDING_MODEL`): the model a new
  palace starts on. Existing palaces never switch on their own;
  `palace status`, `palace_status` and `palace_session_context` report the
  pending migration instead. `embedding_latency_budget_ms`
  (`PALACE_EMBEDDING_LATENCY_BUDGET_MS`) sets the verify latency budget, and
  `PALACE_EMBED_THREADS` caps ONNX threads.
- **Embedding bake-off** (`tests/embedding_bakeoff.rs`, opt-in with
  `PALACE_RUN_BAKEOFF=1`): recall and speed per model on the coding-agent
  eval and on probes from a real palace, plus a ranking-weight grid with
  `PALACE_BAKEOFF_TUNE=1`. Measured on a 10,700-drawer palace:

  | Model | Coding eval R@1 | Palace probes R@1 | Indexing | Query p95 |
  |---|---:|---:|---:|---:|
  | `minilm-l6-v2` | 0.902 | 0.850 | 112 drawers/s | 2.3 ms |
  | `minilm-l6-v2-q8` | 0.922 | 0.860 | 204 drawers/s | 2.6 ms |
  | `bge-small` | 0.863 | 0.910 | 55 drawers/s | 7.2 ms |
  | `bge-small-q8` | 0.863 | 0.915 | 103 drawers/s | 5.5 ms |
  | `bge-base-q8` | 0.863 | 0.920 | 39 drawers/s | 11.0 ms |

### Changed

- **Batch embedding is 3-4x faster.** Batches padded every text to the
  longest one and ran slower than one-at-a-time embedding (29 vs 90
  drawers/s). Texts are now sorted by length and run 8 at a time: 107-115
  drawers/s with MiniLM. `repair`, `upgrade-embeddings` and `import` embed in
  batches and write each batch in one transaction.
- **The palace records its embedding model** in `meta.active_embedding_model`.
  Existing palaces are marked `minilm-l6-v2` on first open; no vector is
  rewritten. Stored vectors of another length are skipped by search instead
  of being compared, so a mismatch degrades to keyword search.
- **Library API:** `embedder::embed_query` and `embed_documents` replace
  `embed_one` and `embed_batch`, which remain as deprecated wrappers.
  Query embedding adds the model's instruction prefix (BGE).
  `palace doctor` and `palace_verify` report the active model.

## [0.17.1] - 2026-10-20

### Added

- **Standing instructions at every session start.** The session-start hook
  now injects every drawer in `general/preferences` verbatim, ahead of the
  project recall and for every project and client, under a "Standing
  instructions (override defaults)" heading. Up to 20 rules are injected,
  ranked by importance then recency; importance-5 rules are always kept.
  Before this, those rules only surfaced when a prompt happened to match them.

- **The protocol says Palace is the only persistent memory.** Installed
  rules and the MCP instructions, for every profile, now tell agents never to
  write memories to a client's built-in memory files (such as Claude Code's
  `~/.claude/projects/*/memory/`), that standing user rules live in
  `general/preferences` and override harness defaults, and to file new ones
  there. `palace doctor` reports rules without this line as weak; re-run
  `palace install` to update them.

### Fixed

- **`palace_preference_search` finds filed rules.** Preference tagging now
  depends on where a drawer came from. Anything filed into a `preferences`
  room is a preference whatever its wording; agent-filed drawers also match
  third-person and imperative rules ("Standing instruction from ...", "do
  not use", "must never"); mined project files are never tagged, so code that
  happens to say "always use" no longer crowds the results; mined
  conversations keep first-person matching. Existing drawers are re-tagged
  once when the palace is first opened by this version.
  `upgrade-embeddings --refresh-preferences` uses the same rules.

## [0.17.0] - 2026-10-15

### Changed

- **`palace doctor` flags rules without the tool-search load step.** A rule
  installed before 0.16.1 is now reported as weak, with a hint to re-run
  `palace install`.
- **`palace_status` is compact by default.** It no longer returns per-room
  counts, the protocol text, or the AAAK spec, cutting its output by more
  than half; agents call it at the start of every session, and the protocol
  already arrives through MCP instructions and rule files. Pass
  `verbose: true` to get the old fields back. `palace_get_aaak_spec` still
  serves the AAAK spec.
- **Hooks now track Palace use per agent session.** Palace's MCP usage log
  is keyed by server process, so it could not tell whether *this* session
  consulted memory. The prompt and after-tool hooks now record each
  session's prompts, tool calls, and Palace use in a new `hook_sessions`
  table (pruned after 7 days). Claude Code's after-tool hook also matches
  `mcp__palace__.*` for this; it no longer runs recall on Palace's own
  calls. `palace doctor` reports a Claude hook with the old matcher as
  missing, so re-run `palace install` after upgrading.

### Added

- **Prompt reminder until a session uses Palace (Claude Code).** While a
  session has not called any Palace tool, the prompt hook adds a one-line
  reminder to load the palace tools, run the session-start calls, and search
  before answering questions about past work. It stops as soon as any
  Palace tool runs, and skips slash commands and very short prompts.
- **Stop nudge for sessions that never used Palace (Claude Code).** The stop
  hook now judges Claude Code sessions on their own activity instead of any
  Palace use in the last 6 hours. A session with real work (2+ prompts or 3+
  tracked tool calls) that saved nothing is asked to record it, including
  sessions that never touched Palace. Trivial sessions stay silent, and
  another session's activity no longer silences or triggers the nudge.

## [0.16.2] - 2026-10-15

### Security

- **Bumped `rustls` to 0.23.46** for RUSTSEC-2026-0346, -0347, -0348 and
  -0349, and dropped the temporary ignores from `.cargo/audit.toml`.

## [0.16.1] - 2026-10-15

### Fixed

- **Protocol rule now tells deferring clients to load the palace tools
  first.** The Claude desktop app ignores the `anthropic/alwaysLoad` hint
  and lists `palace_*` tools by name only, so sessions skipped SESSION
  START. Every profile's rule now opens SESSION START with a step to load
  the nine protocol tools in one batch via tool search. Re-run
  `palace install` to pick up the new rule text.

### Security

- **Temporarily ignoring RUSTSEC-2026-0346, -0347, -0348 and -0349** in
  `.cargo/audit.toml`. They affect `rustls` 0.23.45 (pulled in by `hf-hub`
  through `ureq`); the fix, 0.23.46, is not on crates.io yet. The ignores
  will be dropped once `rustls` can be bumped.

## [0.16.0] - 2026-10-12

### Added

- **Gemini CLI, VS Code (Copilot), OpenCode and Windsurf.** `palace install`
  now wires four more agents: MCP server, memory protocol rule, and the
  automatic memory hooks where the agent supports them.
  - Gemini CLI: `SessionStart`, `BeforeAgent`, `AfterTool` and `AfterAgent`
    hooks in `~/.gemini/settings.json`. Gemini runs hooks only in trusted
    folders.
  - VS Code: `~/.copilot/hooks/palace.json` with session-start, post-tool
    recall and the stop save nudge. VS Code's prompt hook cannot inject
    context, so there is no prompt-time recall.
  - OpenCode: a generated plugin at `~/.config/opencode/plugins/palace.js`
    bridges OpenCode's events to `palace hook --client opencode`. The rule is
    added through `instructions`, leaving the global `AGENTS.md` slot (and
    OpenCode's `~/.claude/CLAUDE.md` fallback) alone.
  - Windsurf: MCP and global rules only. Cascade hooks cannot inject context;
    Devin Local already reads the Claude Code hooks.
- **Cline, Zed and Goose.**
  - Cline: shared `cline_mcp_settings.json`, an always-on rule in
    `~/.cline/rules/`, and `UserPromptSubmit`/`PostToolUse` hook scripts in
    `Documents/Cline/Hooks`. A hook script you wrote yourself is never
    overwritten or removed.
  - Zed: `context_servers` in `settings.json` and Zed's global `AGENTS.md`.
    Zed's agent has no hooks.
  - Goose: a stdio extension in `config.yaml`, `.goosehints`, and a Stop-only
    plugin in `~/.agents/plugins/palace` that nudges Goose to save its work.
- `--client all` includes the new agents only when their config folder
  exists.

### Fixed

- JSON configs with comments or trailing commas (JSONC, as Zed, VS Code and
  Cursor allow) no longer make `palace install` fail. They are rewritten as
  plain JSON; the original stays in the `.bak` backup.

## [0.15.0] - 2026-09-27

### Added

- **Prompt-time recall hook.** `palace install` now registers a
  `UserPromptSubmit` hook for Claude Code and Codex that searches Palace with
  the submitted question and injects the relevant drawers before the agent
  answers. A history-style question with no hits gets a one-line nudge to call
  `palace_search`. Trivial prompts and slash commands stay silent. Re-run
  `palace install` to pick it up.

### Changed

- **Auto-recall is scoped to the current project.** Hook recall drops drawers
  from other mined project wings, plus diary entries recorded for another
  project (by `project_path` metadata or the AAAK `PROJ:` tag). Topic wings
  still surface. The relevance threshold rose from 0.3 to 0.4, and each
  recalled line now cites its drawer id.

## [0.14.2] - 2026-09-23

### Security

- **Bumped `rustls` to 0.23.45** for RUSTSEC-2026-0285 (TLS 1.3 handshake
  messages accepted across encryption level boundaries).
- **Bumped `anyhow` to 1.0.104** for RUSTSEC-2026-0190 (unsoundness in
  `Error::downcast_mut()`).
- **Bumped `der` to 0.8.2**, replacing a yanked version.
- **Bumped `notify` to 8**, which drops the unmaintained `instant` crate
  (RUSTSEC-2024-0384).

### Changed

- **CI now runs `cargo audit --deny warnings`**, so unmaintained, unsound,
  and yanked advisories fail the build instead of passing silently.

## [0.14.1] - 2026-09-01

### Fixed

- **`palace_diary_read`, `palace_diary_search`, and `palace_recall_check` MCP
  tool schemas didn't document `agent_name` as required**, even though the
  server enforces it — a client generating calls from the schema alone had
  no signal to include it. Added a `"Your agent name (required)"`
  description to each.

## [0.14.0] - 2026-08-26

### Fixed

- **`palace_mine` timed out on larger active repos even with `dry_run` or
  `--limit`** — the file walk was single-threaded and descended into `.git`
  (100k-1M+ objects on a long-lived repo) before any filtering happened;
  `dry_run` still ran the full embedding pass and only skipped the DB write;
  and `--limit` truncated the walk result *before* checking which files had
  actually changed, so it bounded nothing and reprocessed the same first N
  files on every call. The walk is now parallel (`ignore::WalkBuilder::build_parallel`)
  with an explicit directory deny-list (`.git`, `node_modules`, `target`,
  `build`, `dist`, `vendor`, etc.) and a max file size; `dry_run` skips
  embedding entirely; and `mine()` now processes candidates in
  `MINE_BATCH_SIZE`-file windows (read → hash → chunk → embed → write →
  commit) with `--limit` bounding actual new/updated files processed, making
  limited calls resumable — a later call picks up exactly where the last one
  left off instead of reprocessing the same files.
- **`palace_remember` silently dropped every fact after the first per
  wing/room** — the drawer id was derived from a hardcoded `source_file`
  ("palace_remember") and `chunk_index` (0), so distinct remembered facts in
  the same wing/room collided onto the same id and `INSERT OR IGNORE`
  dropped everything but the first, with no error surfaced. `source_file` is
  now derived from the fact's content hash.
- **`palace_search` could return far more than `limit`'s worth of data** —
  `source_context` (fetches neighboring chunks for a hit) had no wing/room
  scope and no row limit. Hand-filed drawers (`palace_add_drawer`,
  `palace_remember`) commonly share an empty `source_file` and `chunk_index`
  0, and a hit like that matched every such drawer across the *entire*
  palace rather than just its neighbors — observed inflating a `limit: 5`
  search to ~500KB. Now scoped to the hit's wing/room with a hard `LIMIT`,
  and skipped entirely when `source_file` is empty.

### Changed

- **MCP `palace_mine` progress now reports from every phase**, not just
  while writing — walking, hashing, chunking, embedding, writing, and
  pruning each send their own `notifications/progress` update (with a
  `message` field naming the phase), so a slow mine no longer goes silent
  during the parts that used to take the longest.
- **The embedding model now warms up in the background at MCP server
  start** instead of loading lazily inside the first tool call that needs
  it, so a cold HuggingFace download no longer risks exceeding that call's
  timeout.
- Mining's write path bulk-loads previously-mined file hashes once per run
  instead of one query per file, widens SQLite's page cache/temp store for
  the duration of a mine, batches BM25 term inserts into a single statement
  per drawer instead of one per term, and skips a redundant `DELETE` on the
  fresh-insert path.

## [0.13.0] - 2026-08-17

### Added

- **`mine` is now a sync, not a one-shot ingest** — re-running `palace mine`
  (or the MCP `palace_mine` tool) against a project you already mined used to
  skip every file that already had drawers, forever, even after you edited
  it. `mine` now content-hashes each file (tracked in a new `mined_files`
  table) and: re-mines files whose hash changed, replacing their old drawers
  with fresh ones instead of leaving stale content in place; leaves
  unchanged files untouched; and removes drawers for previously-mined files
  that no longer exist on disk (bounded by an on-disk existence check, so
  `--limit` or a widened `.gitignore` can never be mistaken for mass
  deletion). `palace watch`'s file watcher got the same fix — editing a
  watched file now updates its drawer content instead of being silently
  ignored by the old insert-only behaviour, and deleting a watched file now
  removes its drawers. `mine()`'s return value changed from `()` to a
  `MineSummary` (new/updated/unchanged/removed file counts, drawers
  added/removed), surfaced in the CLI's mine report and in the MCP
  `palace_mine` result's new `summary` field.

### Fixed

- **CLI and MCP text still said "MemPalace"** — the `init`, `mine`,
  `mine-convos`, and onboarding banners, the AAAK dialect spec returned by
  `palace_get_aaak_spec`/`palace_status`, and the usage-telemetry module doc
  now use the current **Palace** branding. Legacy `mempalace` migration
  handling in `install` (0.1.x config/rule cleanup) is intentionally
  unchanged.

## [0.12.0] - 2026-08-03

### Fixed

- **`palace mine` hangs/timeouts on larger-but-not-huge projects** — mining
  wrote every drawer, and every unique BM25 term within it, as its own
  separate SQLite autocommit transaction with no cached prepared statements.
  A project with a few thousand chunks turned into hundreds of thousands of
  individual DB round-trips, which could stall for minutes and breach an MCP
  client's timeout. Writes are now batched into chunked transactions (~200
  files per commit) using `prepare_cached` statements for the hot insert
  paths (`add_drawer`, `index_bm25_terms`); `convo_miner::mine_convos` got the
  identical fix. Embedding was also reworked to keep file reading/chunking
  parallel (Rayon) but embed sequentially in larger cross-file batches
  instead of one tiny ONNX call per file, removing contention on the shared
  embedding session.

### Changed

- **MCP `palace_mine` reports live progress** — `miner::mine` now accepts an
  optional progress callback invoked after each file is written. When an MCP
  client requests progress via `_meta.progressToken` on the `tools/call`
  request, the stdio server streams `notifications/progress` messages as
  mining proceeds instead of staying silent for the whole call, so a slow
  mine no longer looks indistinguishable from a hung server.

## [0.11.0] - 2026-07-07

### Added

- **Memory protocol via MCP `initialize` instructions** — the server now sends
  the profile-aware Palace Memory Protocol in `InitializeResult.instructions`.
  Clients that honor the field (Claude Desktop/Cowork, Claude Code, and others)
  inject it into the agent's system prompt at session start, so memory use is
  automatic in every project even on clients with no hook system and where
  tools are deferred behind tool search (which also ignores
  `anthropic/alwaysLoad`). The text includes a note telling tool-deferring
  clients to batch-load the nine protocol tools in one tool-search call.

## [0.10.0] - 2026-07-03

### Added

- **Non-developer profiles** — a usage profile (`coding` (default), `creative`,
  or `personal`) now shapes Palace for its audience. Set it with
  `palace install --profile <name>`; it persists to `~/.palace/config.json` and
  can be overridden per process with `PALACE_PROFILE`.
  - The injected agent rule (`RULE_BODY`) and the MCP `palace_status` protocol
    text are now persona-shaped: worldbuilding/canon wording for `creative`,
    notes/people/continuity wording for `personal`. `coding` is unchanged.
  - Room auto-detection uses topic-first maps per profile — characters, places,
    lore, factions, sessions, timeline for `creative`; people, health, finances,
    home, schedule, notes for `personal`.
- **MCP prompts** — the server now implements `prompts/list` and `prompts/get`
  (advertised via the `prompts` capability) with `continue-session` and
  `save-session` prompts, giving Claude Desktop users one-click session
  continuity without hooks.
- **`palace_memory_report` tool** — a human-readable inventory of what the palace
  remembers (active profile, per-wing/room counts, recent activity), for
  inspecting memory without a UI.

## [0.9.1] - 2026-07-02

### Added

- **MCP Bundle (`.mcpb`) release artifact** — the release workflow now assembles a
  single `palace-<version>.mcpb` bundle containing the Linux x86_64, macOS
  arm64, and Windows x86_64 binaries plus an MCPB `manifest.json` (binary server
  type with per-platform overrides). The bundle and its SHA-256 are uploaded as
  release assets, enabling one-click install in MCPB-aware hosts.
- **Official MCP registry auto-publish** — a `server.json` (namespace
  `io.github.ancientice/palace-rs`, MCPB package pointing at the release bundle)
  is published to `registry.modelcontextprotocol.io` on every tagged release. The
  release workflow authenticates via GitHub Actions OIDC (no stored secret) and
  fills in the version, download URL, and bundle hash automatically.

## [0.9.0] - 2026-06-29

### Added

- **Ambient warm-start recall at session start** — the `SessionStart` hook now
  injects real recalled memory alongside the protocol text: recent diary entries
  for the session's project (cross-agent, so a different agent the next day still
  benefits) plus the top drawers of the wing the `cwd` maps to. Prior
  investigations land in context deterministically, without the agent having to
  call any palace tool. Fail-open: a missing or empty palace yields the protocol
  text alone. Applies to every client with a `SessionStart` hook (Claude Code,
  Codex, Cursor).

### Fixed

- **Read recall gap** — `PostToolUse` auto-recall fired for the `Read` tool (it is
  in the installed matcher) but never surfaced anything, because the query
  extractor did not read Claude's `file_path` field. Reads now surface relevant
  prior memory. The Cursor `postToolUse` matcher was also aligned to
  `Grep|Read|Glob` for parity with Claude.
- **UTF-8 truncation panic in memory layers** — snippet truncation in the L1/L2/L3
  layer renderers sliced on a byte index (`&s[..197]` / `&s[..297]`), panicking
  when a multibyte character (e.g. `─`, `—`) straddled the boundary — reachable
  via `palace wake-up`, `palace recall`, and `palace search` on real mined
  content. Truncation is now char-boundary safe.

## [0.8.0] - 2026-06-19

### Added

- **First-class protocol tools** — the nine memory-protocol-critical MCP tools
  (`palace_status`, `palace_session_context`, `palace_diary_search`,
  `palace_project_status`, `palace_search`, `palace_kg_query`,
  `palace_preference_search`, `palace_diary_write`, `palace_kg_add`) now emit
  `_meta."anthropic/alwaysLoad" = true` in `tools/list`. Clients that honor the
  hint (Claude Code >= 2.1.121) keep these resident at session start instead of
  deferring them behind tool search, so the mandatory three-trigger protocol
  (SESSION START / BEFORE ANSWERING / AFTER WORK) no longer depends on the agent
  remembering to load the tools first. All other tools remain deferrable to keep
  standing context cost low.

### Fixed

- **Docs** — updated remaining contributor, mission, and Claude notes references
  from the old `mempalace-rs` / `mempalace mcp` names to `palace-rs` /
  `palace mcp`.

## [0.7.0] - 2026-06-13

### Added

- **First-class wings registry** — a new `wings` table is now the source of truth
  for every wing (both code repos and non-repo topics), recording `kind`
  (`project`/`topic`), `description`, `project_path`, and `last_mined_at`. It is
  populated idempotently on every database open by backfilling distinct wings
  already present on drawers (`wing_diary__*`/`general`/`conversations` are
  inferred as topics, everything else as projects), so existing palaces upgrade
  automatically without touching drawer data.
- **MCP project-awareness and on-demand mining** — three new MCP tools:
  `palace_project_status` (reports whether the current repo is `mined` /
  `registered_not_mined` / `unknown`, with a recommendation), `palace_mine`
  (mines a code repository on demand after the user agrees, auto-initialising
  `palace.yaml` for first-time repos and running with its own short-lived
  connection so the server's shared connection is untouched), and
  `palace_create_wing` (declares a topic wing for non-repo users such as sales
  or PMs). `palace_remember` and `palace_add_drawer` now auto-register an unknown
  wing as a topic, and `palace_list_wings` returns full registry records.
- **`palace wings` CLI subcommand** — lists registered wings with their kind,
  drawer counts, and last mined time.
- **Session-start PROJECT CHECK guidance** — the bundled memory protocol now
  tells agents to call `palace_project_status` when entering a workspace, ask the
  user before mining a repo (mining is repo-only and implicitly initialises it),
  and offer `palace_create_wing` for non-repo topics.

### Changed

- **Mining records registry state** — `miner::mine` marks the wing as mined
  (`set_wing_mined`) on success, the watcher refreshes mined state, and `mine`
  gained a `quiet` flag so MCP-triggered mining does not write progress to the
  JSON-RPC stdout stream.

## [0.6.1] - 2026-06-13

### Removed

- **Dead `llm` module and `--no-llm` flag** — the unused local LLM refinement
  scaffolding (`src/llm.rs`), its `pub mod llm;` export, the empty `llm` Cargo
  feature, and the `palace init --no-llm` flag have been removed. Nothing in the
  default path used them.

### Fixed

- **No more panic on an invalid built-in entity pattern** — `compile_regex` in
  the entity detector no longer `panic!`s if a built-in regex fails to compile;
  it logs to stderr and falls back to a never-matching pattern so detection
  degrades gracefully instead of crashing. Covered by new tests that verify the
  built-in patterns compile and the fallback behaves.

### Changed

- **Crate metadata** — removed the broken `docs.rs/palace-rs` documentation link
  (the crate is not published there) and pointed `homepage` at
  `https://palacememory.com`.
- **Docs** — corrected stale `MEMPALACE_*` / `mempalace.yaml` migration claims in
  the README (those names were removed in 0.3.0) and linked `palacememory.com`
  for remote mode.
- **CI/release** — the install smoke matrix now targets `aarch64-apple-darwin`
  to match the actual macOS runner architecture, and the release workflow runs an
  `install-smoke` job that downloads the freshly published asset on macOS and
  Linux and verifies an end-to-end install.

## [0.6.0] - 2026-06-09

### Added

- **Remote MCP mode (shared palace-server client)** — `palace mcp` can now run as
  a transparent stdio→HTTP bridge to a shared remote `palace-server` instead of the
  local palace. Every AI client keeps its existing stdio registration; when remote
  mode is on, each JSON-RPC request is forwarded to the server's `/mcp` endpoint
  with a `Bearer` API key and the response is streamed back verbatim
  (`application/json` and `text/event-stream` both handled). This lets a whole team
  share one memory backend in their own infrastructure without per-client URL/header
  wiring.
  - **`palace remote set --endpoint <url> [--api-key <key>]`** — store the remote
    endpoint and `ps_…` API key. The endpoint accepts a bare host, a base URL, or a
    full `/mcp` URL (normalised automatically). Omit `--api-key` to be prompted on
    stdin so the key never lands in shell history.
  - **`palace remote on` / `palace remote off`** — switch the MCP server between the
    remote palace-server and the local palace.
  - **`palace local`** — alias for `palace remote off`.
  - **`palace remote status`** — show the current MCP mode, normalised endpoint, and
    masked API key.
  - **`palace remote test`** — one-shot connectivity + auth probe that runs the MCP
    `initialize` handshake and reports the number of tools the remote exposes.
  - New configuration surface: `PALACE_MCP_MODE`, `PALACE_REMOTE_ENDPOINT`, and
    `PALACE_API_KEY` environment variables, plus the `mcp_mode`, `remote_endpoint`,
    and `remote_api_key` keys in `~/.palace/config.json` (written with owner-only
    `0600` permissions since the file holds the API key).
  - For non-standard responses, the proxy unwraps palace-server's text envelope for
    `initialize` and `tools/list` so any spec-compliant MCP client understands the
    handshake, while passing `tools/call` and error responses through unchanged.

## [0.5.0] - 2026-06-02

### Added

- **Automatic memory hooks (all clients)** — `palace install` now registers
  user-scope `session start`, `post tool use`, and `stop` hooks for every client
  that supports them, enforcing memory use in every project without per-project
  rules. `post tool use` auto-recalls relevant memory while the agent
  investigates; `stop` nudges the agent to record its work when it engaged Palace
  but saved nothing. Coverage:
  - **Cursor** — `~/.cursor/hooks.json` (recall matched to `Grep`/`Read`).
  - **Claude Code** — `~/.claude/settings.json` nested hooks (recall matched to
    `Grep`/`Read`/`Glob`).
  - **Codex** — `~/.codex/hooks.json` nested hooks (recall matched to `Bash`,
    since Codex investigates through the shell; run `/hooks` once to trust them).
  - **Claude Desktop** — no hook system, so it remains rules-only (`CLAUDE.md`).

  Claude Code and Codex share a "Claude-style" output dialect
  (`hookSpecificOutput.additionalContext`; `decision: "block"` + `reason` on
  stop), selected via `palace hook <event> --client <cursor|claude|codex>`. The
  `palace::hooks` module exposes the pure, client-aware response builders.
- **Cross-agent recall** — `palace_diary_search` accepts `all_agents` and
  `project_path` to surface investigations recorded by any agent, and
  `palace_session_context` falls back to another agent's recent project work when
  the caller has none, so a different agent the next day still benefits from
  prior work.

### Changed

- **Write-path dedup** — `palace_diary_write` (scoped per agent) and
  `palace_remember` now skip near-duplicate content, preventing diary/fact bloat
  from repeated similar writes. Durable decisions still belong in the
  deduplicated knowledge graph.

### Fixed

- **Resilient model download** — the embedding model fetch now retries with
  exponential backoff, so transient HuggingFace failures (notably HTTP 429 rate
  limiting) no longer fail the first embedding call or CI. CI also caches the
  downloaded model (`~/.cache/huggingface`) across runs to avoid repeated
  downloads.

## [0.4.0] - 2026-05-22

### Added

- **Preference lane v2** — preference-shaped drawers now store a
  `preference_span` metadata field and optional `pref_embedding` secondary
  vector. Preference queries receive a separate `preference_match` score so the
  known `single-session-preference` weakness can improve without adding an LLM
  to the default path.
- **Query intent provenance** — searches classify queries as `preference`,
  `decision`, `how_to`, `definition`, `temporal`, or `unknown`, and return the
  intent in MCP and `Palace::search_with_provenance` results.
- **Optional local rerank path** — `PALACE_RERANK=1`, `palace search --rerank`,
  or `palace_search({"rerank": true})` reranks top hybrid candidates and returns
  `rerank_score` provenance. The default search path is unchanged.
- **Gain v2 feedback** — `palace_gain` now accepts an optional `record` payload
  for explicit usefulness feedback and reports `precision_at_1`,
  `precision_at_5`, and per-intent precision. Diary entries that cite returned
  drawer IDs also infer useful feedback automatically.
- **Eval CI lane** — CI now runs the coding-agent memory eval separately and
  checks the sampled LongMemEval baseline guard.

### Changed

- `palace upgrade-embeddings --refresh-preferences` and
  `palace_upgrade_embeddings({"refresh_preferences": true})` can refresh
  preference-span embeddings while re-embedding drawers.
- `Palace::search_with_provenance` is additive: results include
  `preference_match`, `intent`, and `rerank_score`.

## [0.3.2] - 2026-05-15

### Changed

- **Agent rule restructured into 3 hard trigger blocks** — `RULE_BODY` (installed
  into `.cursor/rules/palace.mdc`, `.codex/AGENTS.md`, `.claude/CLAUDE.md`) and
  `PALACE_PROTOCOL` (embedded in `palace_status` MCP response) are now structured
  as three imperative blocks: **SESSION START**, **BEFORE ANSWERING**, and
  **AFTER WORK**. The previous 11-step and 9-step numbered lists caused agents to
  front-load steps 1–2 and deprioritise the rest; the new block layout makes each
  trigger an unconditional gate, improving `palace_diary_search` and
  `palace_kg_query` call rates in practice.
- **`rule_is_weak` detection** updated to check for the new block keywords
  (`SESSION START`, `BEFORE ANSWERING`, `AFTER WORK`) rather than the old numbered
  step phrases. Run `palace install` to refresh installed rules.

## [0.3.1] - 2026-05-15

### Added

- **`palace_import`** MCP tool — import drawers from a JSON snapshot produced
  by `palace_export`. Skips drawers that already exist (idempotent). Returns
  `inserted`, `skipped`, and `total` counts.
- **`palace_upgrade_embeddings`** MCP tool — re-embeds all drawers using the
  current embedding model. Run after upgrading the model to keep search quality
  consistent.
- **`palace_prune`** MCP tool — deletes drawers filed more than `older_than_days`
  days ago. Irreversible; export first if unsure.
- **`palace prune --older-than-days N [--dry-run]`** CLI command.
- **`palace upgrade-embeddings`** CLI command.
- **`palace timeline [--entity <name>]`** CLI command — human-readable
  chronological view of knowledge-graph facts, optionally filtered to one entity.

## [0.3.0] - 2026-05-15

### Removed

- **`mempalace` shim binary** — the backwards-compatibility binary that
  re-exec'd `palace` with a deprecation notice has been removed as promised
  in 0.2.0. If you are still calling `mempalace` in scripts or MCP configs,
  replace it with `palace`. Run `palace install` to update MCP client configs
  automatically.
- **`MEMPALACE_PALACE_PATH` and `MEMPALACE_ENTITY_LANGUAGES` environment
  variables** — only the `PALACE_*` equivalents are now honoured.
  Update any scripts or CI that set the old names.
- **`MEMPALACE_SOURCE_DIR`, `MEMPALACE_PROJECT`, `MEMPALACE_GAIN_DISABLED`
  environment variables** — replaced by `PALACE_SOURCE_DIR`,
  `PALACE_PROJECT`, and `PALACE_GAIN_DISABLED` respectively.
- **`MEMPALACE_OPENAI_COMPAT_BASE_URL`** — replaced by
  `PALACE_OPENAI_COMPAT_BASE_URL`.
- **`PalaceConfig::migrate_legacy_dir` / `migrate_legacy_from`** — the
  automatic `~/.mempalace → ~/.palace` directory migration has been removed.
  Users who have not yet migrated should copy their data manually or use
  an earlier release to perform the migration first.
- **`MempalaceConfig` type alias** — removed; use `PalaceConfig` directly.
- **Legacy `mempalace.yaml` / `mempal.yaml` project config fallbacks** —
  `palace mine` now requires a `palace.yaml` in the project root.
  Run `palace init` to generate one if it is missing.

### Migration from 0.2.x

- Replace all `mempalace` binary invocations with `palace`.
- Rename `MEMPALACE_*` environment variables to their `PALACE_*` equivalents.
- Rename `mempalace.yaml` / `mempal.yaml` project config files to
  `palace.yaml` (or run `palace init` to regenerate).

## [0.2.2] - 2026-05-15

### Added

- **`palace seed-adoption-facts`** CLI command and **`palace_seed_adoption_facts`**
  MCP tool to seed durable KG facts for the four supported clients, the
  memory-first protocol, quality gates, and project role. The seed is
  idempotent so repeated runs add only missing active facts.
- KG seed helpers for adoption facts and safe fact replacement, including
  invalidating an old active fact before inserting the new one.

### Changed

- Installed agent rules now require the full memory lifecycle: `palace_status`
  plus `palace_session_context` at session start, `palace_diary_search` before
  continuing prior work, KG tools for durable facts, repeat-question recall, and
  explicit memory-vs-code-search routing.
- `palace_status` protocol text now mirrors the stronger four-agent memory
  workflow so MCP clients see the same guidance at runtime.
- `palace doctor` weak-rule detection now checks for session warm-start, diary
  recall, KG add/query/invalidate, repeat-question routing, and memory routing.
- `palace gain` accounting now counts non-empty `palace_session_context` and
  `palace_diary_search` calls as diary recalls, recognizes additional KG query
  response shapes as KG facts, and tracks repeated diary queries as repeat
  questions avoided.

### Fixed

- Renamed the install-rule integration test binary to avoid Windows treating it
  like an installer that requires elevation.

## [0.2.1] - 2026-05-13

### Added

- MCP tools **`palace_verify`** (registered tools vs required set, SQLite
  `integrity_check`, corrupted embedding counts, embedding model cache hint),
  **`palace_recall_check`** (batch hybrid-search probes with expected
  `source_file` and rank), and **`palace_conflicts`** (likely contradictory
  active KG triples for the same subject and predicate).
- **`palace doctor`**: flags **weak** installed rules that omit memory-first /
  code-search-first routing; prints **adoption warnings** when a client is not
  configured or needs `palace install` to refresh rules.
- **`palace install`** default agent rule text: memory-first retrieval before
  grep for remembered context, when to prefer code search, and citing Palace
  provenance in answers.
- **`palace gain`** / `GainReport`: **per-tool** p50/p95 latency (top tools by
  call volume), included in text output and JSON.

### Changed

- Legacy **`~/.mempalace` → `~/.palace` migration** now **merges** by copying
  only files that are missing in the destination (safe if `~/.palace` already
  exists or was partially initialised). Added `PalaceConfig::migrate_legacy_from`
  for explicit legacy paths; avoids copying when legacy and destination are the
  same canonical directory.
- Hybrid ranker: raised the **coding-agent boost cap** (0.35 → 0.65) and added
  eval-focused query/text boosts for coding-agent retrieval tests.
- Raised crate **`recursion_limit`** to compile the expanded MCP server module.

### Fixed

- **CI**: Windows install smoke test asserts install paths using **`USERPROFILE`**
  instead of assuming `C:\Users\runneradmin`.

## [0.2.0] - 2026-05-12

### Changed

- **Renamed the project from `mempalace` to `palace`.** The crate is now
  published as `palace-rs`, the primary binary is `palace`, the MCP tools are
  `palace_*` (e.g. `palace_status`, `palace_search`, `palace_kg_query`,
  `palace_diary_write`), the config/data directory moved from `~/.mempalace`
  to `~/.palace`, and environment variables moved from `MEMPALACE_*` to
  `PALACE_*`.
- Release assets are now named `palace-<version>-<target>.{tar.gz,zip}` and
  ship the `palace` binary as the headline artifact.

### Added

- `mempalace` backwards-compatibility shim binary that re-execs `palace` with a
  deprecation notice on stderr. Ships in the 0.2.x line only and will be
  **removed in 0.3.0**.
- `palace install` automatically migrates existing MCP client configs
  (Cursor, Codex, Claude Code) and rule files from the legacy `mempalace`
  entries to the new `palace` entries.
- Automatic migration of `~/.mempalace` to `~/.palace` on first run when the
  legacy directory exists and the new one does not.
- `MEMPALACE_*` environment variables are still honored with a printed
  deprecation warning that points at the new `PALACE_*` names.

### Deprecated

- The `mempalace` binary, `MEMPALACE_*` environment variables, and the legacy
  `~/.mempalace` data directory. All keep working in 0.2.x and will be removed
  in 0.3.0.

### Migration

- Run `palace install` once to rewrite MCP client configs and rules.
- Update scripts, hooks, and CI to call `palace` instead of `mempalace`.
- Rename any `MEMPALACE_*` environment variables to their `PALACE_*` equivalents.

## [0.1.9] - 2026-05-08

### Added

- Agent-memory reliability release focused on fuzzy preference recall, session continuity, and source-grounded MCP search.
- Preference-tagged drawers are now detected on explicit drawer writes and content updates, while preserving unrelated drawer metadata.
- Filter-aware preference recall can supplement hybrid search without crossing requested wing or room boundaries.
- `Palace::search_with_provenance` exposes structured library search results with combined, cosine, BM25, and coding-agent boost scores.
- MCP session context now returns recent diary metadata with project path, topic, timestamp, tags, session ID, and compact text.

### Changed

- MCP search results include clearer score provenance and adjacent source context for agent citation.
- Coding-agent retrieval evals now include additional preference and session-continuity questions for the 0.1.9 reliability lane.

## [0.1.0] - 2026-05-02

### Added

- SQLite-backed drawers, knowledge graph, closets, tunnels, and BM25 metadata.
- Hybrid search combining local vectors and BM25 keyword scoring.
- MCP stdio server, CLI, and Rust `Palace` facade.
- Entity metadata, hall routing, origin detection, i18n language config, and optional LLM refinement hooks.
- Public repository metadata, license, attribution, and release workflow.
- Crates.io package name: `mempalace-rust` (the repository remains `mempalace-rs`).
