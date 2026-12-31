//! Index lifecycle: discover transcript files, parse what changed, rebuild
//! postings and persist the index.

use crate::model::*;
use crate::parse_claude::parse_claude;
use crate::parse_codex::parse_codex;
use crate::tokenize::token_hashes;
use crate::util::{home_dir, now_rfc3339, ts_millis};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Where everything lives. Overridable through environment variables so tests
/// (and unusual setups) can point lore at other directories.
#[derive(Clone, Debug)]
pub struct Paths {
    pub claude_dir: PathBuf,
    pub codex_dir: PathBuf,
    pub index_file: PathBuf,
}

impl Paths {
    pub fn from_env() -> Paths {
        let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
        let env_path = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let lore_home = env_path("LORE_HOME").unwrap_or_else(|| home.join(".lore"));
        let claude_dir =
            env_path("LORE_CLAUDE_DIR").unwrap_or_else(|| home.join(".claude").join("projects"));
        let codex_dir =
            env_path("LORE_CODEX_DIR").unwrap_or_else(|| home.join(".codex").join("sessions"));
        let index_file = lore_home.join("index.bin");
        let _ = &lore_home;
        Paths {
            claude_dir,
            codex_dir,
            index_file,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Claude,
    ClaudeSubagent,
    Codex,
}

#[derive(Clone, Debug)]
pub struct SourceFile {
    pub path: PathBuf,
    pub kind: SourceKind,
}

fn walk_files(root: &Path, out: &mut Vec<PathBuf>) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                out.push(p);
            }
        }
    }
}

/// Find every transcript file under the configured roots.
pub fn discover(paths: &Paths) -> Vec<SourceFile> {
    let mut out = Vec::new();

    let mut files = Vec::new();
    walk_files(&paths.claude_dir, &mut files);
    for p in files {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !name.ends_with(".jsonl") {
            continue;
        }
        let sub = p
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("subagents"));
        out.push(SourceFile {
            path: p,
            kind: if sub {
                SourceKind::ClaudeSubagent
            } else {
                SourceKind::Claude
            },
        });
    }

    let mut files = Vec::new();
    walk_files(&paths.codex_dir, &mut files);
    for p in files {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.ends_with(".jsonl") || name.ends_with(".jsonl.zst") {
            out.push(SourceFile {
                path: p,
                kind: SourceKind::Codex,
            });
        }
    }

    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn stat_file(path: &Path) -> Option<(u64, i64)> {
    let md = std::fs::metadata(path).ok()?;
    let size = md.len();
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Some((size, mtime_ms))
}

#[derive(Debug, Default, Clone)]
pub struct SyncReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub sessions: usize,
    pub messages: usize,
    pub text_bytes: usize,
    pub total_sources: usize,
    pub took_ms: u128,
}

impl SyncReport {
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.removed > 0
    }
}

/// Load the index from disk; a missing or incompatible file yields an empty index.
pub fn load_index(path: &Path) -> Index {
    match std::fs::read(path) {
        Ok(bytes) => match bincode::deserialize::<Index>(&bytes) {
            Ok(idx) if idx.version == INDEX_VERSION => idx,
            _ => Index::new(),
        },
        Err(_) => Index::new(),
    }
}

/// Persist the index atomically (write a temp file, then rename).
pub fn save_index(path: &Path, index: &Index) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("bin.tmp");
    let bytes = bincode::serialize(index).context("failed to serialize index")?;
    std::fs::write(&tmp, &bytes).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))?;
    Ok(())
}

fn parse_source(src: &SourceFile) -> ParsedFile {
    let res = match src.kind {
        SourceKind::Claude => parse_claude(&src.path, false),
        SourceKind::ClaudeSubagent => parse_claude(&src.path, true),
        SourceKind::Codex => parse_codex(&src.path),
    };
    match res {
        Ok(Some(p)) => p,
        Ok(None) => ParsedFile::default(),
        Err(e) => {
            if std::env::var_os("LORE_DEBUG").is_some() {
                eprintln!("lore: failed to parse {}: {e:#}", src.path.display());
            }
            ParsedFile::default()
        }
    }
}

/// Bring `index` in sync with the files on disk. Unchanged files (same size
/// and mtime) are skipped; changed files are re-parsed and their old messages
/// and sessions replaced; deleted files are dropped. Postings are rebuilt when
/// anything changed.
pub fn sync_index(index: &mut Index, sources: &[SourceFile]) -> Result<SyncReport> {
    let t0 = Instant::now();
    let mut report = SyncReport::default();

    let mut seen: HashSet<String> = HashSet::new();
    // Paths whose previous docs must be dropped (changed or removed files).
    let mut stale_paths: HashSet<String> = HashSet::new();
    let mut old_keys_touched: HashSet<String> = HashSet::new();
    let mut new_parsed: Vec<ParsedFile> = Vec::new();
    let mut new_sources: BTreeMap<String, SourceState> = BTreeMap::new();

    for src in sources {
        let key_str = src.path.to_string_lossy().into_owned();
        seen.insert(key_str.clone());
        let Some((size, mtime_ms)) = stat_file(&src.path) else {
            continue;
        };
        if let Some(prev) = index.sources.get(&key_str) {
            if prev.size == size && prev.mtime_ms == mtime_ms {
                report.unchanged += 1;
                new_sources.insert(key_str, prev.clone());
                continue;
            }
        }
        let parsed = parse_source(src);
        stale_paths.insert(key_str.clone());
        if let Some(prev) = index.sources.get(&key_str) {
            report.updated += 1;
            for k in &prev.keys {
                old_keys_touched.insert(k.clone());
            }
        } else {
            report.added += 1;
        }
        let keys: Vec<String> = parsed
            .session
            .as_ref()
            .map(|s| vec![s.key.clone()])
            .unwrap_or_default();
        new_sources.insert(
            key_str,
            SourceState {
                size,
                mtime_ms,
                keys,
            },
        );
        new_parsed.push(parsed);
    }

    for (path, prev) in &index.sources {
        if !seen.contains(path) {
            report.removed += 1;
            stale_paths.insert(path.clone());
            for k in &prev.keys {
                old_keys_touched.insert(k.clone());
            }
        }
    }

    let debug = std::env::var_os("LORE_DEBUG").is_some();
    let t_parsed = t0.elapsed().as_millis();
    if report.changed() {
        // A session key can be produced by several files (Codex splits one
        // session across several rollout files). Only drop a session when no
        // remaining source still provides it.
        let still_live: HashSet<&String> =
            new_sources.values().flat_map(|s| s.keys.iter()).collect();
        for k in &old_keys_touched {
            if !still_live.contains(k) {
                index.sessions.remove(k);
            }
        }
        // Drop the docs of every changed or removed file, by source path.
        let old_messages = std::mem::take(&mut index.messages);
        let mut kept: Vec<Message> = old_messages
            .into_iter()
            .filter(|m| !stale_paths.contains(&m.source))
            .collect();
        for parsed in new_parsed {
            if let Some(s) = parsed.session {
                index.sessions.insert(s.key.clone(), s);
            }
            kept.extend(parsed.messages);
        }
        index.messages = kept;
        index.sources = new_sources;
        index.built_at = now_rfc3339();
        finalize_sessions(index);
        index.postings_dirty = true;
        if debug {
            eprintln!(
                "lore: sync: parse {} ms, apply {} ms (postings left to the caller)",
                t_parsed,
                t0.elapsed().as_millis() - t_parsed
            );
        }
    }

    report.sessions = index.sessions.len();
    report.messages = index.messages.len();
    report.text_bytes = index.messages.iter().map(|m| m.text.len()).sum();
    report.total_sources = index.sources.len();
    report.took_ms = t0.elapsed().as_millis();
    Ok(report)
}

/// Recompute per-session counts and time span from the messages themselves, so
/// sessions spread over several files get consistent metadata.
fn finalize_sessions(index: &mut Index) {
    // key -> (messages, prompts, first_ms, first_ts, last_ms, last_ts)
    let mut stats: HashMap<String, (u32, u32, i64, String, i64, String)> = HashMap::new();
    for m in &index.messages {
        let e = stats.entry(m.session_key.clone()).or_insert((
            0,
            0,
            i64::MAX,
            String::new(),
            i64::MIN,
            String::new(),
        ));
        e.0 += 1;
        if m.role == "user" {
            e.1 += 1;
        }
        let ms = ts_millis(&m.ts);
        if ms > 0 {
            if ms < e.2 {
                e.2 = ms;
                e.3 = m.ts.clone();
            }
            if ms > e.4 {
                e.4 = ms;
                e.5 = m.ts.clone();
            }
        }
    }
    for (key, s) in index.sessions.iter_mut() {
        if let Some((n, prompts, _, start, _, end)) = stats.get(key) {
            s.n_messages = *n;
            s.n_prompts = *prompts;
            if !start.is_empty() {
                s.started_at = start.clone();
            }
            if !end.is_empty() {
                s.ended_at = end.clone();
            }
        }
    }
}

/// Rebuild the inverted index (token hash → postings) from `index.messages`.
pub fn rebuild_postings(index: &mut Index) {
    let mut postings: HashMap<u64, Vec<Posting>> = HashMap::new();
    let mut total_toks: u64 = 0;
    for (doc, m) in index.messages.iter_mut().enumerate() {
        let mut toks = token_hashes(&m.text);
        m.toks = toks.len() as u32;
        total_toks += m.toks as u64;
        toks.sort_unstable();
        let mut i = 0usize;
        while i < toks.len() {
            let mut j = i + 1;
            while j < toks.len() && toks[j] == toks[i] {
                j += 1;
            }
            postings.entry(toks[i]).or_default().push(Posting {
                doc: doc as u32,
                tf: (j - i) as u32,
            });
            i = j;
        }
    }
    index.avg_len = if index.messages.is_empty() {
        0.0
    } else {
        (total_toks as f64 / index.messages.len() as f64) as f32
    };
    index.postings = postings;
    index.postings_dirty = false;
}

/// Load the index and, when `sync` is set, pick up changed files.
///
/// `need_postings` is `true` for commands that search (and for `lore index`):
/// when messages changed, the inverted index is rebuilt before returning.
/// Commands like `show` / `list` / `stats` pass `false` — they only need the
/// session and message tables, so a changed transcript stays cheap.
pub fn ensure(
    paths: &Paths,
    sync: bool,
    quiet: bool,
    need_postings: bool,
) -> Result<(Index, Option<SyncReport>)> {
    let mut index = load_index(&paths.index_file);
    if !sync {
        if need_postings && index.postings_dirty {
            rebuild_postings(&mut index);
        }
        return Ok((index, None));
    }
    let sources = discover(paths);
    let first_time = index.sources.is_empty() && !sources.is_empty();
    if first_time && !quiet {
        eprintln!(
            "lore: building the index for the first time ({} transcript files)…",
            sources.len()
        );
    }
    let report = sync_index(&mut index, &sources)?;
    let mut to_save = report.changed();
    if need_postings && index.postings_dirty {
        let t = Instant::now();
        rebuild_postings(&mut index);
        if std::env::var_os("LORE_DEBUG").is_some() {
            eprintln!("lore: rebuilt postings in {} ms", t.elapsed().as_millis());
        }
        to_save = true;
    }
    if to_save {
        let t = Instant::now();
        save_index(&paths.index_file, &index)?;
        if std::env::var_os("LORE_DEBUG").is_some() {
            eprintln!("lore: saved index in {} ms", t.elapsed().as_millis());
        }
    }
    Ok((index, Some(report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use serde_json::json;

    fn sync_rb(index: &mut Index, sources: &[SourceFile]) -> SyncReport {
        let r = sync_index(index, sources).unwrap();
        if r.changed() {
            rebuild_postings(index);
        }
        r
    }

    fn claude_file(dir: &TempDir, name: &str, session: &str, prompt: &str) -> PathBuf {
        let p = dir.path().join("projects").join("proj").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let lines = [
            json!({"type":"user","sessionId":session,"cwd":"/w/proj","timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":prompt}}),
            json!({"type":"assistant","sessionId":session,"cwd":"/w/proj","timestamp":"2026-12-01T10:00:05Z","message":{"model":"m1","content":[{"type":"text","text":"Answer about merge logic"}]}}),
        ];
        std::fs::write(
            &p,
            lines
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        p
    }

    #[test]
    fn sync_add_update_remove_and_incremental() {
        let dir = TempDir::new();
        let claude_dir = dir.path().join("projects");
        let paths = Paths {
            claude_dir: claude_dir.clone(),
            codex_dir: dir.path().join("codex-empty"),
            index_file: dir.path().join("lore-home").join("index.bin"),
        };
        claude_file(&dir, "s1.jsonl", "sess-1", "First prompt about merge");
        claude_file(&dir, "s2.jsonl", "sess-2", "第二个会话 cache");

        let sources = discover(&paths);
        assert_eq!(sources.len(), 2);
        let mut index = Index::new();
        let r1 = sync_rb(&mut index, &sources);
        assert_eq!((r1.added, r1.updated, r1.removed), (2, 0, 0));
        assert_eq!(index.sessions.len(), 2);
        assert_eq!(index.messages.len(), 4);
        assert!(index
            .postings
            .contains_key(&crate::tokenize::token_hash("mer")));
        assert!(index
            .postings
            .contains_key(&crate::tokenize::token_hash("第二"))); // CJK bigram token
        save_index(&paths.index_file, &index).unwrap();

        // unchanged -> no work, no rebuild
        let r2 = sync_rb(&mut index, &sources);
        assert_eq!(
            (r2.added, r2.updated, r2.removed, r2.unchanged),
            (0, 0, 0, 2)
        );
        assert!(!r2.changed());

        // modify one file (different size) -> updated only that one
        let p1 = claude_dir.join("proj").join("s1.jsonl");
        let mut content = std::fs::read_to_string(&p1).unwrap();
        content.push('\n');
        content.push_str(
            &json!({"type":"user","sessionId":"sess-1","cwd":"/w/proj","timestamp":"2026-12-01T10:01:00Z","message":{"role":"user","content":"Follow-up about deployment"}}).to_string(),
        );
        std::fs::write(&p1, content).unwrap();
        let r3 = sync_rb(&mut index, &sources);
        assert_eq!(
            (r3.added, r3.updated, r3.removed, r3.unchanged),
            (0, 1, 0, 1)
        );
        assert_eq!(index.messages.len(), 5);
        assert!(index
            .postings
            .contains_key(&crate::tokenize::token_hash("dep")));
        // old doc for s1 was replaced, not duplicated
        assert_eq!(
            index
                .messages
                .iter()
                .filter(|m| m.session_key == "claude-code:sess-1")
                .count(),
            3
        );

        // remove one file -> its session and docs disappear
        std::fs::remove_file(claude_dir.join("proj").join("s2.jsonl")).unwrap();
        let sources = discover(&paths);
        let r4 = sync_rb(&mut index, &sources);
        assert_eq!(r4.removed, 1);
        assert!(!index.sessions.contains_key("claude-code:sess-2"));
        assert_eq!(index.messages.len(), 3);
        assert!(!index
            .postings
            .contains_key(&crate::tokenize::token_hash("cac")));
    }

    #[test]
    fn same_session_split_across_files_survives_updates() {
        let dir = TempDir::new();
        let claude_dir = dir.path().join("projects");
        let paths = Paths {
            claude_dir: claude_dir.clone(),
            codex_dir: dir.path().join("codex-empty"),
            index_file: dir.path().join("lore-home").join("index.bin"),
        };
        // Two files that share one session id (Codex splits a session across
        // several rollout files; two exports of one Claude session behave the same).
        let a = claude_file(&dir, "part-a.jsonl", "shared", "Part A prompt about alpha");
        let b = claude_file(&dir, "part-b.jsonl", "shared", "Part B prompt about beta");
        let mut index = Index::new();
        let sources = discover(&paths);
        let r = sync_rb(&mut index, &sources);
        assert_eq!(r.added, 2);
        assert_eq!(index.sessions.len(), 1);
        assert_eq!(index.messages.len(), 4);
        let s = index.sessions.get("claude-code:shared").unwrap();
        assert_eq!(s.n_messages, 4);
        assert_eq!(s.n_prompts, 2);

        // Update part A -> part B's messages must survive.
        let mut content = std::fs::read_to_string(&a).unwrap();
        content.push('\n');
        content.push_str(
            &json!({"type":"user","sessionId":"shared","cwd":"/w/proj","timestamp":"2026-12-01T10:05:00Z","message":{"role":"user","content":"Part A follow-up about gamma"}}).to_string(),
        );
        std::fs::write(&a, content).unwrap();
        let sources = discover(&paths);
        let r = sync_rb(&mut index, &sources);
        assert_eq!(r.updated, 1);
        assert_eq!(index.messages.len(), 5);
        let texts: Vec<&str> = index.messages.iter().map(|m| m.text.as_str()).collect();
        assert!(texts.iter().any(|t| t.contains("Part B prompt")));
        assert!(texts.iter().any(|t| t.contains("gamma")));
        assert!(index
            .postings
            .contains_key(&crate::tokenize::token_hash("bet")));
        let s = index.sessions.get("claude-code:shared").unwrap();
        assert_eq!(s.n_messages, 5);
        assert!(s.started_at < s.ended_at);

        // Remove part A -> only part B remains, the session is still alive.
        std::fs::remove_file(&a).unwrap();
        let sources = discover(&paths);
        sync_rb(&mut index, &sources);
        assert_eq!(index.messages.len(), 2);
        assert!(index.sessions.contains_key("claude-code:shared"));
        assert!(!index
            .postings
            .contains_key(&crate::tokenize::token_hash("alp")));

        // Remove part B -> the session disappears.
        std::fs::remove_file(&b).unwrap();
        let sources = discover(&paths);
        sync_rb(&mut index, &sources);
        assert_eq!(index.messages.len(), 0);
        assert!(!index.sessions.contains_key("claude-code:shared"));
    }

    #[test]
    fn load_missing_or_corrupt_index_is_empty() {
        let dir = TempDir::new();
        let missing = dir.path().join("nope.bin");
        assert!(load_index(&missing).messages.is_empty());
        let bad = dir.path().join("bad.bin");
        std::fs::write(&bad, b"not an index").unwrap();
        assert!(load_index(&bad).messages.is_empty());
    }
}
