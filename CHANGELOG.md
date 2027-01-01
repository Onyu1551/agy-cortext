# Changelog

All notable changes to `agy-cortext` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - Unreleased

### Provenance
- Bootstrapped as a standalone derivative repository (`Onyu1551/agy-cortext`)
  from [`sunstrikes/agy-memory`](https://github.com/sunstrikes/agy-memory)
  `v0.2.0` (`5e9dc64`, Apache-2.0) and
  [`openai/codex`](https://github.com/openai/codex) `codex-rs/memories/` +
  `codex-rs/ext/memories/` (`f8cc658d`, Apache-2.0).
- Preserved root `LICENSE` (Apache-2.0) and `crates/codex-memory-core` +
  `upstream/codex-sync.json` for continued upstream Codex tracking; added
  top-level `NOTICE` attributing both upstream projects.

### Changed (Namespace & Manifest Isolation)
- Rebranded CLI crate and binary to `agy-cortext-cli` / `agy-cortext`,
  workspace data root to `~/.agy-cortext/` (lock `~/.agy-cortext.lock`),
  environment variables to `AGY_CORTEXT_*`, startup XML tag to
  `<agy-cortext-context>` (while continuing to strip legacy
  `<agy-memory-context>` blocks in redaction), MCP servers to `agy-cortext-ui`
  and `cortext-engram` (shortened from `agy-cortext-engram` to stay within
  Antigravity's 64-character MCP tool name prefix limit under
  `agy plugin validate --strict`), sidebar entrypoint to `open_cortext_dashboard`
  (`"Cortext 记忆"`), skill to `cortext-consolidate` (`/cortext-consolidate`),
  and stripped subagents to `agy-cortext-phase1-extractor` and
  `agy-cortext-phase2-consolidator`.
- Updated `plugin.json` to include only officially supported Antigravity
  manifest fields (`name`, `displayName`, `version`, `description`, `author`,
  `homepage`, `repository`, `suggestedPrompts`).
- Made `hooks.json` and `mcp_config.json` platform-agnostic by resolving bare
  `agy-cortext` and `engram` from `PATH` (removing hardcoded `/usr/local/bin/`
  paths and third-party `mcp_agy-fast_*` matchers).
- Updated `crates/memory-bench` to resolve `engram` via `ENGRAM_BIN` or `PATH`
  instead of a hardcoded `/usr/local/bin/engram` path.
