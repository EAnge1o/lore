# lore — design notes

> How session transcripts become a small, fast, offline-searchable index — and why it is built this way.

## 1. Goals and non-goals

**Goals**

1. Find anything you (or an agent) wrote in a past Claude Code or Codex session: *which session, when,
   in which project, in what role, with which words around it*.
2. One command to go back: `lore resume <id>` starts `claude --resume <id>` / `codex resume <id>` in the
   session's project directory.
3. Zero services: one Rust binary, a local index file, no network code, no C toolchain, no runtime installs.
4. Fast enough to be a reflex: first index of ~500 files in ~12 s, incremental check in ~10 ms, a query in
   a few hundred milliseconds.
5. Honest semantics: a match is an exact, case-insensitive **substring** of the message — for English,
   code and Chinese alike.

**Non-goals (v0.1)**

* Semantic / embedding search. lore is lexical on purpose; hybrid search is on the roadmap.
* Summarising or answering questions about sessions (that is the agent's job; lore feeds it).
* Writing to agent transcripts. lore only ever reads them.
* Indexing everything. Thinking traces, tool outputs, attachments and images are skipped because they
  dominate the bytes and rarely contain the “why”.

## 2. Architecture

```
            discover (walk roots)                 parse changed files                 persist
 ┌──────────────────────────────────┐   ┌──────────────────────────────┐   ┌────────────────────┐
 │ ~/.claude/projects/**/*.jsonl    │   │ parse_claude  → messages     │   │ ~/.lore/index.bin  │
 │   (main + subagents/)            │──▶│ parse_codex   → messages     │──▶│  (bincode, atomic) │
 │ ~/.codex/sessions/**/rollout-*   │   │   (.jsonl + .jsonl.zst)      │   └─────────┬──────────┘
 └──────────────────────────────────┘   └──────────────────────────────┘             │
                        ▲ stat (size, mtime) per file                                │ load (~0.25 s)
                        └──────────── skip unchanged ◀──── sources[path].state ─────┘
                                                                                      │
        commands:  search ──▶ candidates (postings) ─▶ exact substring verify ─▶ BM25 ─▶ snippets
                   show / list / stats / open   (messages + sessions only — no postings needed)
                   resume ──▶ claude --resume <id> | codex resume <id>   (cwd = recorded project)
```

Source of truth are the transcripts on disk. The index is a derived cache; deleting it loses nothing.

## 3. Data model (`src/model.rs`)

```rust
pub struct Index {
    pub version: u32,                                // INDEX_VERSION; mismatch -> rebuild
    pub built_at: String,
    pub sources: BTreeMap<String, SourceState>,      // file path -> (size, mtime_ms, session keys)
    pub sessions: BTreeMap<String, SessionMeta>,     // session key -> metadata
    pub messages: Vec<Message>,                      // doc table; index = doc id
    pub postings: HashMap<u64, Vec<Posting>>,        // token hash -> [(doc, tf)], sorted by doc
    pub avg_len: f32,                                // average tokens per message (BM25)
    pub postings_dirty: bool,                        // messages changed since the last postings rebuild
}
```

`SessionMeta` holds the key (`claude-code:<id>`, `claude-subagent:<parent>#<agentId>`, `codex:<id>`), the
raw resumable `id`, `agent`, `project` (cwd), `project_name`, `title`, `started_at` / `ended_at`,
`models`, `git_branch`, the transcript `file`, counts (`n_messages`, `n_prompts`), Claude token usage and
`resumable`.

`Message` holds `session_key`, `source` (the transcript file it came from), `idx`, `role`
(`user` | `assistant` | `tool`), `ts`, `text` and `toks` (token count for BM25 length normalisation).

`Posting { doc, tf }` — a doc is one message. Posting lists are built in ascending doc order, so set
operations are simple two-pointer intersections.

### Session keys and multiple files per session

Claude Code writes one file per session (and one per subagent, whose `sessionId` is the *parent* id; the
subagent transcript gets its own key with an `#<agentId>` suffix and `resumable = false`).

Codex splits a single session across **several rollout files** that share a `session_meta.id`
(observed: 78 recent files → 37 distinct ids). lore therefore keys Codex sessions by id but tracks each
message's `source` file, and in `sync_index`:

* stale docs are dropped **by source path**, never by session key;
* a session meta entry is only removed when **no remaining source** still provides that key;
* after any change, `finalize_sessions` recomputes `n_messages`, `n_prompts`, `started_at` and
  `ended_at` from the merged message set, so multi-file sessions report consistent numbers.

`resolve_session` (used by `show`, `resume`, `open`) matches an exact key, an id prefix, or a key prefix;
when several entries share one id (main + subagents), the resumable main session wins.

## 4. Parsers

### 4.1 Claude Code (`src/parse_claude.rs`)

A transcript is JSONL; records we look at:

| record | used for |
|---|---|
| `type: "user"` with string content, or array of `text` blocks | prompt message. Records with `isMeta: true` or a `tool_result` block are not prompts |
| `type: "assistant"`, `message.content[]` | `text` → assistant message; `tool_use` → tool message `Name: target`; `thinking` ignored |
| `type: "custom-title"` / `<session>/custom-title.json` | session title |
| `type: "summary"` | fallback title |
| `sessionId`, `cwd`, `gitBranch`, `agentId`, `message.model`, `message.usage` | metadata |

Tool summaries pick the useful field per tool: `Bash` → `command`, `Read/Edit/Write/MultiEdit/NotebookEdit`
→ `file_path`, `Grep/Glob` → `pattern`, `WebFetch` → `url`, `WebSearch` → `query`, `Task/Agent` →
`description`, anything else → compact JSON (truncated to 240 chars, whitespace collapsed).

Token usage accumulates `input_tokens + cache_creation_input_tokens + cache_read_input_tokens` and
`output_tokens`.

Title precedence: explicit custom title → `custom-title.json` → summary → first user prompt (80 chars).

### 4.2 Codex (`src/parse_codex.rs`)

Rollouts are JSONL (optionally zstd). Records used:

| record | used for |
|---|---|
| `session_meta` | session id (`session_id` / `id`), `cwd` (or first `runtime_workspace_roots`), git branch |
| `turn_context` | model |
| `response_item` → `message` (role `user` / `assistant`) | message text from content blocks (`input_text` / `output_text` / any `text` field) |
| `response_item` → `function_call` | `name: cmd` (from JSON `arguments.cmd` / `command`, else raw) |
| `response_item` → `custom_tool_call` | e.g. `apply_patch: a.rs, b.rs` (from `*** Add/Update/Delete File:` lines, else first text) |

Everything else — `event_msg`, `world_state`, `token_usage_record`, `reasoning`,
`function_call_output`, `custom_tool_call_output` — is ignored. Lines are decoded into a small typed
struct with `serde`; unknown fields (the huge `output` strings, `world_state` blobs) are skipped by
`serde` without being materialised.

**Harness noise.** Codex injects many non-human messages with role `user`. They are filtered by their
leading text: `<environment_context`, `<external_browser_tabs`, `<guardian_context_omission`,
`<app-context`, `<user_instructions`, `<permissions`, `<collaboration_mode`, `<turn_aborted`, `<image`,
`</image`, `<in-app-browser-context`, `<user_shell_command`, `>>> ` block markers, `The following is the
Codex agent history`, `The active permission profile`, `The Codex agent has requested`,
`Planned action JSON:`, `Assess the exact planned action`, `Reviewed Codex session id:`, `Host notice:`,
and planned-action JSON objects (`{…"command"…"workdir"…}`). Codex Desktop also wraps a real request as
`# Files mentioned by the user:\n…\n## My request:\n<request>` — `strip_attachment_wrapper` keeps only the
request. This cut the indexed text from 24.8 MB to 22.5 MB and removed the junk titles the first run
produced (“The following is the Codex agent history…”).

**zstd.** `ruzstd` is used in streaming mode (`FrameDecoder` + `BlockDecodingStrategy::UptoBlocks(1)`).
zstd archives may contain several concatenated frames; `MultiFrameReader` decodes frames in a loop
(skipping skippable frames) until the underlying file is exhausted, so a frame boundary in the middle of
a JSON line is transparent. Tested with single-frame and two-frame fixtures.

**Fallbacks.** If a rollout has no `session_meta`, the 36-character UUID at the end of the
`rollout-…-<uuid>` filename is used as the id.

## 5. Tokenisation (`src/tokenize.rs`)

Matching must be substring-based, case-insensitive, for ASCII and CJK. The index uses overlapping
character n-grams to generate candidates, then an exact substring check to decide:

| input run | tokens |
|---|---|
| alphanumeric word | lower-cased; if ≥ 3 chars, all overlapping **trigrams** (`retrying` → `ret`, `etr`, `try`, `tryi`, `ryin`, `ying`); 1–2 char words produce none |
| CJK run | every **unigram** plus every overlapping **bigram** (`为什么` → `为` `什` `么` `为什` `什么`) |

Tokens are represented by 64-bit FNV-1a hashes (`token_hashes`) so no strings are allocated per token.
`tokenize()` (string version) exists in tests and is checked to produce the same boundaries.

Why hashing is safe: postings only *narrow* the candidate set. Every candidate is verified with
`haystack.to_lowercase().contains(term)` on the real text — a hash collision can only add a candidate
that then fails verification, never change the answer. A term with **no tokens** (1–2 characters or pure
punctuation) is verified by scanning all documents.

For BM25 the number of tokens per message is `message.toks`; `avg_len` is maintained in
`rebuild_postings`.

## 6. Query pipeline (`src/search.rs`)

1. **Parse** — `parse_query` splits on whitespace, keeps `"quoted phrases"` together, treats a leading
   `-` (after `--` or via `-x/--exclude`) as exclusion, and a bare `OR` / `--any` as OR mode.
2. **Candidates** — for each term, intersect the posting lists of its tokens (smallest list first). AND
   mode intersects the term candidate sets; OR mode unions them. Empty-token terms return “all docs”,
   which is the identity for AND and “all docs” for OR — verification handles them.
3. **Filters** — role, agent, project substring, session prefix, `--since` (epoch-ms compare) are
   applied per document before verification.
4. **Verify** — exact, case-insensitive substring test for every positive term (all in AND mode, any in
   OR mode) and for every excluded term (none may appear).
5. **Score** — BM25 over the query tokens: `idf = ln(1 + (N − df + 0.5)/(df + 0.5))`,
   `tf·(k1+1)/(tf + k1·(1 − b + b·dl/avg))` with `k1 = 1.2`, `b = 0.75`, multiplied by a role weight
   (user 1.25, assistant 1.0, tool 0.75). Ties break on recency; `--sort recent` sorts by timestamp.
6. **Snippet** — around the first match: a window of ~150 characters (36 before), clipped to
   whitespace where possible, whitespace collapsed to one line, every occurrence of a positive term in
   the window wrapped in `\x1b[1;33m…` (colour) or `[…]` (plain). JSON results carry the plain snippet
   and the full message text.

## 7. Incremental sync (`src/index.rs`)

```
for each discovered file:
    stat (size, mtime_ms)
    unchanged?  -> carry SourceState over, skip parsing
    else        -> parse, mark path stale, remember touched session keys
removed files   -> mark path stale, touched keys
if nothing changed: done (no rebuild, no write)
drop stale docs by Message.source
drop session metas whose keys are still referenced by any remaining source
insert new metas/messages; finalize_sessions(); postings_dirty = true
```

`ensure(paths, sync, quiet, need_postings)` is the single entry point used by every command:

* `search` and `lore index` pass `need_postings = true`: if `postings_dirty`, `rebuild_postings` runs and
  the index is saved.
* `show`, `list`, `stats`, `resume`, `open` pass `false`: they only need the session and message tables.
  Messages changed → `postings_dirty` is saved with the index, and the next search rebuilds postings.
  With a live Claude Code session appending to its transcript this is what keeps `show`/`list` at ~0.35 s
  instead of ~0.7 s.

Saving is atomic: serialize to `index.bin.tmp`, then rename over `index.bin`. A corrupt or
version-mismatched file loads as an empty index and is rebuilt from sources on the next sync.

## 8. Performance notes (measured, Windows release build, 527 files / 93k messages / 22.5 MB text)

| step | time |
|---|---|
| parse all 527 files (incl. 276 zstd rollouts) | ~11.6 s |
| rebuild postings (token hashing, sort, run-length) | ~0.33–0.52 s |
| save index (105 MB bincode) | ~0.1–0.2 s |
| load index (for a query) | ~0.25 s |
| stat 527 files for the sync check | ~0.01 s |
| parse one changed Claude session | ~0.04–0.06 s |

The 105 MB index for 22.5 MB of text is the price of trigram + CJK unigram/bigram postings (143k unique
token hashes). It is a local cache; size was traded for query simplicity and speed.

## 9. Privacy and security model

| Concern | Position |
|---|---|
| Network | No networking code, no telemetry, no update checks. |
| What is stored | Session metadata and message text of user prompts, assistant replies and tool-call summaries. Not thinking traces, not tool outputs, not attachments. |
| Where | `~/.lore/index.bin` (override with `LORE_HOME`). Sources are opened read-only. |
| Process execution | Only `lore resume` starts a process: the agent CLI (`claude` / `codex`) found on `PATH`, with `--resume <id>` / `resume <id>`, in the recorded project directory (or the current directory with a warning). |
| Untrusted input | Transcript content is treated as data only: it is parsed by serde, indexed as text, and never executed. |
| Index sharing | The index contains your prompts and replies. Don't share it; share the tool. |

## 10. Testing strategy

* **Unit tests (32)** — tokenizer boundaries and hash consistency, query parsing (quotes, exclusions, OR,
  short terms), Claude parser (roles, tool summaries, thinking skipped, custom titles, subagent keys),
  Codex parser (plain, zstd single-frame and multi-frame, harness-noise filtering, attachment wrapper,
  missing `session_meta`), index sync (add/update/remove, same session across files, corrupt index),
  search semantics (CJK, AND, substring vs token, OR, exclusion, filters, role weights, recent sort),
  snippets, rendering, `--since` parsing, number/byte formatting.
* **End-to-end tests (6)** — the real binary against synthetic `LORE_HOME`/`LORE_CLAUDE_DIR`/
  `LORE_CODEX_DIR` trees: full index→search→show→list→resume flow with JSON assertions, incremental
  sync on modify/add/remove, zstd rollout with harness noise, `resume` spawning a fake agent CLI
  (verifying args and cwd) and the missing-CLI message, subagent handling, CLI help/bad arguments.
* **Portability** — CI runs fmt, clippy (`-D warnings`) and the tests on Ubuntu, Windows and macOS.
* **Demo as a smoke test** — `scripts/make_demo.py` builds a fictional HOME and runs the release binary
  for real; it fails if any command fails, and its output is committed as `docs/demo.svg` / `docs/show.svg`.

## 11. Future work

1. **Hybrid semantic search** — embed messages (locally) and blend cosine similarity with BM25; `engram`
   is a natural integration point.
2. **MCP server (`lore mcp`)** — let agents query their own history (`search_sessions`, `get_session`).
3. **TUI** — result list with preview pane and one-key resume.
4. **Decision-log extraction**, per-project timelines, export to markdown.
5. **More agents** — Gemini CLI, Cursor, Copilot CLI transcripts via the same `ParsedFile` interface.
6. **Index compaction** — delta postings or a two-file layout (message table + postings) to make a
   changed-transcript rebuild cheaper than a full re-tokenise.
