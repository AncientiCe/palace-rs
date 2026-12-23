# Claude Notes

Use `palace mcp` to expose this repository as an MCP server.

Development commands:

```bash
cargo fmt
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo audit
```

Releases: bump `version` in `plugin/.claude-plugin/plugin.json` to the new `Cargo.toml` version in the same release commit (see AGENTS.md section 11).
