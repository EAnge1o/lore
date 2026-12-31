# Changelog

All notable changes to lore are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.1.0] — 2026-12-31

The first release: local, offline search over Claude Code and Codex sessions, with one-command resume.

### Added

- `lore index` — incremental indexer for Claude Code transcripts (`~/.claude/projects/**/*.jsonl`,
  including subagent transcripts) and Codex rollouts (`~/.codex/sessions/**/rollout-*.jsonl` and
  zstd-compressed `.jsonl.zst`, decoded with pure-Rust `ruzstd`, multi-frame streams supported).
  Files are re-parsed only when their size or mtime changes; deleted transcripts are removed.
- `lore search` — case-insensitive substring search across user prompts, assistant replies and tool-call
  summaries. Trigram index for ASCII, unigram+bigram index for CJK; every candidate is verified with an
  exact substring check; BM25 ranking with role weights; highlighted one-line snippets.
  Filters: `--role`, `--agent`, `--project`, `--session`, `--since`, `--exclude`, `--any`, `--sort`,
  `--limit`, `--json`. Queries support quoted phrases, `-exclusions` after `--`, and `OR`.
- `lore show` — session metadata (title, project, window, models, message/prompt counts, Claude token
  usage, transcript path, resume command) and a timeline (`-n`, `--full`, `--prompts`, `--json`).
- `lore list` — recent sessions, newest first (`-n`, `--project`, `--agent`, `--json`; aliases `recent`, `ls`).
- `lore resume` — starts `claude --resume <id>` or `codex resume <id>` in the session's project directory
  (`--print` to only show the command); clear message when the CLI is missing; subagent transcripts
  point to their parent session.
- `lore open` — print the transcript path.
- `lore stats` — corpus overview: sessions by agent, messages by role, text size, vocabulary, time span,
  top projects and models, index size.
- Codex harness-noise filtering (environment context, agent-history replays, approval/permission
  wrappers, image blocks, attachment wrappers keeping `## My request:`).
- Automatic incremental sync before every command (`--no-sync` to skip); lazy postings rebuild
  (`postings_dirty`) so `show`/`list`/`stats` stay fast while a session is being written.
- Environment overrides: `LORE_HOME`, `LORE_CLAUDE_DIR`, `LORE_CODEX_DIR`, `LORE_DEBUG`.
- 32 unit tests + 6 end-to-end tests; CI on Linux, macOS and Windows; generated demo SVGs
  (`docs/demo.svg`, `docs/show.svg`) produced from a real run.

[0.1.0]: https://github.com/EAnge1o/lore/releases/tag/v0.1.0
