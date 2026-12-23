# Palace for Claude Code

Palace gives Claude Code a memory that stays on your computer. It keeps past
decisions, fixes and project notes in one local SQLite file, brings back the
relevant ones as you work, and reminds Claude to save what it learned. Search
uses local embeddings, with no LLM and no API key.

The plugin runs in Claude Code. It starts the `palace` binary you install, so
it does nothing until that binary is on your `PATH`.

## Install

1. Install the binary.

   macOS (Apple Silicon) or Linux (x86_64):

   ```bash
   curl -fsSL https://raw.githubusercontent.com/AncientiCe/palace-rs/main/scripts/install.sh | sh
   ```

   Windows (PowerShell):

   ```powershell
   irm https://raw.githubusercontent.com/AncientiCe/palace-rs/main/scripts/install.ps1 | iex
   ```

   The scripts download a GitHub Release and check its SHA-256. Homebrew and
   building from source are covered in the
   [install guide](https://github.com/AncientiCe/palace-rs#-install).
2. Make sure [Node.js](https://nodejs.org) is installed (`node` on your
   `PATH`). The plugin starts Palace through a small Node script,
   [`scripts/palace.js`](scripts/palace.js).
3. Install the plugin in Claude Code, then restart it:

   ```
   /plugin install palace --marketplace AncientiCe/palace-rs
   ```

## What it adds

**A local MCP server**, `palace mcp`, with tools to search, save and delete
memories, keep a knowledge graph and a work diary, and index a project's files.

**Four hooks**, defined in [`hooks/hooks.json`](hooks/hooks.json):

| Hook | When it runs | What it does |
|---|---|---|
| `SessionStart` | A session starts | Adds instructions for using Palace, your saved preferences and recent notes about the project |
| `UserPromptSubmit` | You send a prompt | Searches Palace with the prompt and adds up to three relevant memories, or a short reminder to use Palace |
| `PostToolUse` | After `Read`, `Grep`, `Glob` or a Palace tool | Adds related memories when Claude looks into something |
| `Stop` | Claude is about to finish | Asks Claude to save its work if the session did real work and saved nothing |

The hooks read your prompt and the tool input to search the local database.
If the `palace` binary is missing, the hooks do nothing and your session
continues.

## Privacy

- **Storage:** memories are stored in `~/.palace` on your computer. They stay
  there until you delete them.
- **No telemetry:** usage counts are kept in the same local database. Nothing
  is sent to the authors of Palace.
- **Network:** Palace downloads its embedding model (about 23 MB) from
  Hugging Face once. After that, it only uses the network if you turn on
  remote mode, which connects it to a Palace Server you choose.
- **Claude:** memories added by the hooks or returned by the tools become part
  of your Claude Code conversation, like any other context.
- **Delete:** remove one memory with the `palace_forget` tool, or everything
  by deleting `~/.palace`.

## Remove

Run `/plugin` in Claude Code and uninstall Palace. Your memories stay in
`~/.palace` until you delete that folder.

## Help

- [Documentation](https://github.com/AncientiCe/palace-rs#readme)
- [Report a problem](https://github.com/AncientiCe/palace-rs/issues)

MIT licensed. See [LICENSE](LICENSE).
