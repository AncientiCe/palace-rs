# Migrating from other memories

How to bring what another memory tool knows into Palace.

- [From claude-mem](#from-claude-mem): observations and session summaries, one command
- [From Python MemPalace](#from-python-mempalace): a full import, one command
- [From another palace database](#from-another-palace-database)
- [From any other memory tool](#from-any-other-memory-tool): mine the originals

Whichever path you take, finish by removing the old tool's MCP server and
hooks from your agent so the two don't compete. `palace install` sets up
Palace's own.

---

## From claude-mem

`palace migrate --claude-mem` reads claude-mem's SQLite database directly.
claude-mem does not need to be running, and its database is opened read-only.

```bash
palace migrate --claude-mem --dry-run   # show what would be added, write nothing
palace migrate --claude-mem             # reads $CLAUDE_MEM_DATA_DIR, or ~/.claude-mem
palace migrate /path/to/claude-mem.db   # another directory, or a backup file
```

`--claude-mem` and `--dry-run` also work together with a path.

Checked on 2026-12-29 with Palace 0.20.22 against a database written by
claude-mem 18.1.0: ten observations from two projects came across, a second run
added nothing, and `palace search` found them. That database held no session
summaries, so summaries are covered by Palace's own tests only.

### What comes across

| claude-mem | Palace |
|---|---|
| Observations: type, title, subtitle, narrative, facts, modified files | One drawer each, in the project's wing, room `claude_mem_summaries` |
| Session summaries: request, investigated, learned, completed, next steps, notes | One drawer each, in the same room |
| Dates | The original date, as `filed_at` |
| Concepts, files read, session, model, branch, commit | The drawer's metadata |

The project name becomes the wing name, so `My-App` files under `my_app`, the
wing `palace mine` uses for that folder. A worktree that claude-mem merged into
its parent project files under the parent.

The import is safe to re-run: entries already in the palace are skipped, so you
can run it again to pick up newer ones.

### These are summaries

claude-mem's model wrote this text; it is not what you or the agent said.
Palace keeps the two apart:

- the room and the `claude-mem/ai-summary/` source show it in search results;
- `palace_preference_search` leaves these entries out, because "the user
  prefers…" in a summary is a paraphrase;
- they get importance 2, below the default of 3.

For the original words, mine your transcripts as well:

```bash
palace mine-convos ~/.claude/projects
```

### What does not

- **User prompts.** The command counts them and leaves them out. Your
  transcripts hold them together with the replies.
- **Vectors.** Every entry is embedded again with Palace's active model.

---

## From Python MemPalace

`palace migrate` reads a Python MemPalace install directly. Python and
ChromaDB do not need to be installed.

```bash
palace migrate                       # reads ~/.mempalace
palace migrate ~/somewhere/.mempalace
palace migrate ~/.mempalace/palace   # the palace directory works too
palace status
```

### What comes across

| Python MemPalace | Palace |
|---|---|
| Drawers in `palace/chroma.sqlite3` (ChromaDB, the default backend) or `palace/sqlite_exact.sqlite3` | Drawers, with wing, room, source file, chunk index, `added_by`, importance, and the original `filed_at` |
| Diary entries in `wing_<agent>` / `diary` | Diary entries in `wing_diary__<agent>`, with topic, agent and date, so `palace_diary_read` and `palace_diary_search` find them |
| Other drawer metadata (hall, topic, tags…) | Kept in the drawer's metadata, plus `migrated_from: mempalace` and the original ID as `legacy_id` |
| `knowledge_graph.sqlite3` | Entities with their type and properties, and every fact, expired ones included, with their validity dates |
| `tunnels.json` | Tunnels between wings and rooms |

The import is safe to re-run: drawers keep a stable ID, and facts and tunnels
already in the palace are skipped. Wings it creates are registered like any
other.

### What does not

- **Vectors.** They come from a different model, so every drawer is embedded
  again with Palace's active model. Large palaces take a while.
- **Closets.** They are an index Palace builds from drawers.
- **Tunnel labels.** Palace tunnels have no label field.

Mined drawers get the ID Palace would give them, so mining the same project
again with `palace mine` lands on them rather than duplicating them.

---

## From another palace database

Point `palace migrate` at a `palace.db` file, or at a directory holding one
(for example an old `~/.mempalace` written by palace 0.1):

```bash
palace migrate ~/old-machine/palace.db
```

Drawers whose ID is already present are skipped.

---

## From any other memory tool

Palace imports only the stores above. Many tools keep summaries, extracted
"facts", or compressed text rather than what was actually said, and Palace
keeps text verbatim. Mine the originals instead, and every drawer cites the
file it came from:

```bash
palace init ~/my-project --yes --auto-mine   # your code and docs
palace split --source ~/Desktop/transcripts  # only for concatenated Claude Code transcripts
palace mine-convos ~/Desktop/transcripts     # Claude Code, Codex, Claude.ai, ChatGPT, Slack exports
palace status
```
