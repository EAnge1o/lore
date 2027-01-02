<div align="center">

# lore

**Local search for your coding-agent sessions.**

`lore search "当时为什么这么做"` → `lore resume 7f3a9c2e`.
Find *why* a change was made in every Claude Code / Codex session on your machine — offline, in milliseconds — and jump straight back into that session.

[![CI](https://github.com/EAnge1o/lore/actions/workflows/ci.yml/badge.svg)](https://github.com/EAnge1o/lore/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.74+](https://img.shields.io/badge/rust-1.74%2B-orange.svg)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg)

[![lore demo — index, search](docs/demo.svg)](docs/demo.svg)

English · [简体中文](README.zh-CN.md)

</div>

---

## The problem

You spent an afternoon with an agent untangling a flaky merge job. Three weeks later the same failure
shows up again — and nobody remembers why the merge logic was turned off in the first place.

The answer *is* on your disk. Claude Code keeps every session in `~/.claude/projects/**/*.jsonl`; Codex
keeps rollouts in `~/.codex/sessions/**/rollout-*.jsonl[.zst]`. On a busy machine that is **hundreds of
files and gigabytes of JSONL** — impossible to `grep` through in your head, and the apps only let you
browse recent sessions.

**lore turns that archive into a searchable memory.**

* **One command to ask** — `lore search "为什么把 merge 逻辑关掉"` returns the exact message, with context, session and timestamp.
* **One command to go back** — `lore resume 7f3a9c2e` reopens that session (`claude --resume <id>` / `codex resume <id>`) in its original project directory.
* **Everything local** — a single Rust binary, a local index at `~/.lore/index.bin`, no server, no account, no telemetry, no network code.
* **Both agents** — Claude Code sessions (including subagent transcripts) and Codex rollouts (including zstd-compressed ones) in one index.

## Demo

[![lore demo — index, search](docs/demo.svg)](docs/demo.svg)

*Every character of the demo is real command output from [`scripts/make_demo.py`](scripts/make_demo.py), run against a throw-away HOME with fictional transcripts.*

Session view and resume command:

[![lore show — one session and resume](docs/show.svg)](docs/show.svg)

## Quick start

**Requirements:** Rust 1.74+ to build. Claude Code and/or Codex with existing sessions to search.

Prebuilt binaries for Linux (x86_64), macOS (Apple Silicon and Intel) and Windows (x86_64) are attached to [Releases](https://github.com/EAnge1o/lore/releases) — unpack the archive for your platform and put `lore` on your `PATH`. Or build from source:

```bash
git clone https://github.com/EAnge1o/lore
cd lore && cargo install --path .

lore index                                   # build the index (~12 s for 527 files / 1.7 GB on first run)
lore search "为什么把 merge 逻辑关掉"          # ask anything, in English, Chinese or code
lore search retry --agent codex --since 7d    # filters: --agent --role --project --session --since
lore show 7f3a9c2e                            # what happened in that session?
lore resume 7f3a9c2e                          # claude --resume 7f3a9c2e-…  (in its project dir)
```

The first command that needs the index builds it automatically — `lore search` works even before you
ever run `lore index` explicitly.

## Commands

| Command | What it does |
|---|---|
| `lore index [--quiet] [--json]` | Build or refresh the index. Incremental: only new or changed transcripts are parsed. |
| `lore search <query…> [options]` | Substring search across every user prompt, assistant reply and tool call. |
| `lore show <id-or-prefix> [-n N] [--full] [--prompts] [--json]` | Session metadata + timeline; `--prompts` lists only user prompts, `--full` prints complete texts. |
| `lore list [-n N] [--project P] [--agent A] [--json]` | Recent sessions, newest first (aliases: `recent`, `ls`). |
| `lore resume <id-or-prefix> [--print]` | Run `claude --resume <id>` or `codex resume <id>` in the session's project directory. `--print` only shows the command. |
| `lore open <id-or-prefix>` | Print the transcript file path (for `less`, an editor, etc.). |
| `lore stats [--json]` | Corpus overview: sessions, messages, projects, models, index size. |

Global options: `--color auto|always|never`, `--no-sync` (use the stored index as-is instead of picking up
changed transcripts first).

### Search options

| Option | Meaning |
|---|---|
| `-n, --limit N` | Maximum results (default 10). |
| `--role user\|assistant\|tool` | Only messages with that role. |
| `--agent claude\|codex\|subagent` | Only sessions of that agent (`claude` = main Claude Code sessions). |
| `--project SUBSTR` | Only sessions whose project path or name contains `SUBSTR`. |
| `--session PREFIX` | Only one session (id or key prefix). |
| `--since 30m\|24h\|7d\|2w\|YYYY-MM-DD` | Only messages at or after that time. |
| `--any` | OR the terms instead of AND (also triggered by a bare `OR` in the query). |
| `-x, --exclude TERM` | Drop messages containing `TERM` (repeatable). |
| `--sort relevance\|recent` | BM25 relevance (default) or newest first. |
| `--json` | Machine-readable output (query, total, took_ms, results[]). |
| `--no-sync` | Skip the automatic incremental sync before searching. |

### Query syntax

```
lore search retry backoff            # both terms, in any order (AND)
lore search "public store"           # quoted phrase
lore search 当时为什么                # Chinese works as a substring, no spaces needed
lore search merge --exclude legacy   # without "legacy"
lore search cache OR pytest          # either term
lore search -- merge -legacy         # raw form: anything after `--` is part of the query
```

Matching is **case-insensitive substring** search, for ASCII and Chinese alike:

* ASCII words are indexed as overlapping character **trigrams** — `retry` finds `retrying`,
  `merge` finds `merger` and `merge_pipeline`;
* CJK runs are indexed as **unigrams + bigrams** — `当时为什么` is found as a phrase, and a single
  character like `税` works too;
* terms of 1–2 characters (or pure punctuation) are verified by scanning all messages — exact, just
  not index-accelerated.

## How it works

```mermaid
flowchart LR
    subgraph sources["Transcripts on disk (read-only)"]
        CC["~/.claude/projects/**/*.jsonl<br/>main + subagent sessions"]
        CX["~/.codex/sessions/**/rollout-*.jsonl[.zst]"]
    end
    CC --> P["parsers<br/>claude · codex (+ pure-Rust zstd)"]
    CX --> P
    P --> I[("~/.lore/index.bin<br/>sessions · messages · postings")]
    I --> S["lore search<br/>candidates → exact verify → BM25"]
    I --> SH["lore show / list / stats"]
    I --> R["lore resume<br/>claude --resume · codex resume"]
```

1. **Discover & parse** — `lore index` walks the two transcript roots. Each file's `(size, mtime)` is
   compared with the stored state; only new or changed files are parsed. Claude Code transcripts yield
   user prompts, assistant text, `tool_use` summaries (`Edit: path`, `Bash: command`, …), model, token
   usage and custom titles. Codex rollouts yield `message`, `function_call` and `custom_tool_call`
   records; harness-injected “user” messages (`<environment_context>`, agent-history replays, …) are
   filtered out.
2. **Index** — messages are tokenised into 64-bit FNV-1a hashes (no per-token strings) and stored in an
   inverted index. The whole index is one bincode file at `~/.lore/index.bin`, written atomically.
3. **Search** — the query is parsed into terms; the postings narrow the candidates; every candidate is
   then checked with an **exact case-insensitive substring test**, so the index can never invent or hide
   a match. Surviving messages are ranked with BM25 (role weight: user 1.25, assistant 1.0, tool 0.75).
4. **Resume** — the session id and project directory are looked up and the agent CLI is started there
   with the right resume arguments.

The full design — data model, tokenizer, incremental sync, same-session-multiple-files handling, edge
cases — is in [`docs/DESIGN.md`](docs/DESIGN.md).

### Real-world numbers

Measured on the author's machine (Windows, release build) over 527 transcript files:

| | |
|---|---|
| Sources | 153 Claude Code sessions · 19 subagent transcripts · 354 Codex rollouts (276 zstd) |
| Corpus | 345 sessions · 93,466 messages · 22.5 MB of searchable text |
| Index | 105 MB at `~/.lore/index.bin` |
| First index (everything) | **11.6 s** (parse 11.6 s + postings 0.5 s + save 0.2 s) |
| Incremental check, nothing changed | **0.01 s** |
| A live transcript changed | parse 0.06 s + postings 0.33 s + save 0.1 s |
| `lore search` (index loaded) | **~0.25 s** end to end, query itself < 5 ms |
| `lore show` / `lore list` | ~0.35 s even when transcripts changed (no postings rebuild) |

The index is a cache: delete `~/.lore/index.bin` at any time and it will be rebuilt from the sources.

## Data sources

| Source | Path | Indexed |
|---|---|---|
| Claude Code | `~/.claude/projects/<project>/<session>.jsonl` | user prompts, assistant `text` blocks, `tool_use` summaries, model, token usage, `custom-title` / `custom-title.json` |
| Claude Code subagents | `…/<session>/subagents/**/*.jsonl` | same, tagged `claude-subagent`, searchable but not directly resumable |
| Codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` | `message` (user/assistant), `function_call` (`exec_command: …`), `custom_tool_call` (`apply_patch: file, …`) |
| Codex (older) | `….jsonl.zst` | same, decoded with the pure-Rust `ruzstd` crate — including multi-frame streams |

Not indexed on purpose: `thinking` / `reasoning` blocks, tool **results** (`tool_result`,
`function_call_output`), attachments and images, Codex harness chatter. They dominate the bytes and add
little to “why did we do this”.

Environment overrides (also used by the tests): `LORE_HOME` (default `~/.lore`),
`LORE_CLAUDE_DIR` (default `~/.claude/projects`), `LORE_CODEX_DIR` (default `~/.codex/sessions`),
`LORE_DEBUG=1` (timing on stderr).

## Resume

```console
$ lore resume 7f3a9c2e --print
cd "C:\work\payments-api" && claude --resume 7f3a9c2e-5b1d-4c1a-9e0f-2a6b8d4c1f77

$ lore resume 01a2cadf --print
cd "C:\work\billing-web" && codex resume 01a2cadf-286c-7350-a62a-7b80839d35d2
```

Without `--print`, `lore resume` starts the agent CLI in the recorded project directory (falling back to
the current directory with a warning if the project folder no longer exists). If the CLI is not on
`PATH`, lore prints the command to run manually and exits with status 1. Subagent transcripts cannot be
resumed on their own — lore points you at the parent session instead.

## Privacy

* **Nothing leaves your machine.** lore has no networking code.
* The index lives in `~/.lore/index.bin` and contains the searchable text of your sessions. Treat it like
  the transcripts themselves.
* Transcript files are only ever opened read-only. `lore resume` is the only command that starts another
  process, and only after you ask for it.

## Honest limits

* **Lexical search only** — no embeddings or semantic similarity (yet). It finds what you remember
  saying, not what you meant.
* **Not everything is indexed** — thinking/reasoning, tool outputs, attachments and images are skipped.
* **Token counts** come from Claude Code transcripts only (Codex usage records are not parsed).
* **Codex sessions split across rollout files** are merged into one session; its message count and time
  span are recomputed from the merged messages, while the title/model come from the most recently parsed
  file.
* **Single-character / punctuation queries** scan every message (exact, but not index-accelerated).
* **Index is a cache** — when Claude Code is actively writing a session, a search picks the change up,
  which costs a postings rebuild (~0.3 s on the corpus above).
* **Resume needs the agent CLI** on `PATH` (`claude`, `codex`); it is looked up with `PATHEXT` on Windows.
* **Format drift** — if Claude Code or Codex change their transcript schemas, the parsers may skip new
  record kinds; unknown records are ignored, never fatal. Bump `INDEX_VERSION` and old indexes rebuild.

## Roadmap

- [ ] Hybrid search: embeddings + lexical (e.g. via [engram](https://github.com/EAnge1o/engram))
- [ ] `lore mcp` — expose `search` / `show` as an MCP server so agents can consult their own past sessions
- [ ] Interactive TUI (`lore tui`) with preview pane and one-key resume
- [ ] `lore export` — markdown/JSON digest of matching sessions
- [ ] Per-project / per-session statistics and “decisions log” extraction
- [ ] More agents (Gemini CLI, Cursor, Copilot CLI transcripts)

Ideas, bug reports and PRs are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md).

## Development

```bash
cargo build --release          # binary at target/release/lore
cargo test                     # 32 unit tests + 6 end-to-end tests
cargo clippy --all-targets -- -D warnings
python scripts/make_demo.py    # regenerate docs/demo.svg and docs/show.svg from a real run
```

Layout: `src/parse_claude.rs` and `src/parse_codex.rs` (transcript parsers), `src/tokenize.rs`
(trigram/CJK tokenizer + query parser), `src/index.rs` (discovery, incremental sync, postings),
`src/search.rs` (candidates → verify → BM25 → snippets), `src/commands.rs` (`show`, `list`, `stats`,
`resume`, `open`), `src/main.rs` (CLI). End-to-end tests live in `tests/e2e.rs` and drive the real
binary against synthetic transcript trees.

## License

[MIT](LICENSE) © 2026 E'Angelo
