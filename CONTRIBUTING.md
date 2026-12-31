# Contributing to lore

Thanks for helping make past coding-agent sessions searchable.

## Ground rules

- **Local only.** lore has no networking code and never will; PRs that add network calls will be declined.
- **Read-only on transcripts.** lore only reads agent transcripts. The single process it may start is the
  agent CLI in `lore resume`, and only when the user asks for it.
- **Exact answers.** Index postings only narrow candidates; the final decision is always an exact
  substring check. Don't change that invariant.
- **Never fail on unknown input.** New transcript record kinds are ignored, not fatal.

## Development

```bash
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
python scripts/make_demo.py   # regenerate docs/demo.svg + docs/show.svg (needs a release build)
```

Useful env vars: `LORE_HOME`, `LORE_CLAUDE_DIR`, `LORE_CODEX_DIR` (override locations — the tests use
them), `LORE_DEBUG=1` (timing on stderr), `LORE_BIN` (binary used by `scripts/make_demo.py`).

## Where things live

| File | Responsibility |
|---|---|
| `src/parse_claude.rs` | Claude Code JSONL parser (+ tool summaries, custom titles, subagent keys) |
| `src/parse_codex.rs` | Codex rollout parser (+ multi-frame zstd reader, harness-noise filtering) |
| `src/tokenize.rs` | trigram / CJK tokenizer, token hashes, query parser |
| `src/index.rs` | discovery, incremental sync, postings rebuild, persistence |
| `src/search.rs` | candidates → verify → BM25 → snippets → rendering |
| `src/commands.rs` | `show`, `list`, `stats`, `resume`, `open`, session resolution |
| `src/model.rs` | on-disk data model |
| `tests/e2e.rs` | end-to-end scenarios driving the real binary |

## Adding an adapter (another agent)

Produce `SessionMeta` + `Message` values like the two existing parsers and wire the source discovery in
`src/index.rs` (`SourceKind`, `discover`, `parse_source`). A parser is a pure function
`&Path -> Result<Option<ParsedFile>>`; add a fixture-based unit test with realistic records, and an
end-to-end test if the source layout is new.

## Pull requests

1. One logical change per PR; include tests and a `CHANGELOG.md` entry under *Unreleased*.
2. `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` must pass locally.
3. For ranking or tokenizer changes, state the effect on search results (e.g. a query that matches
   differently) in the PR description.
