//! Query execution: candidate generation through the inverted index, exact
//! substring verification, BM25 scoring, filters, snippets and rendering.

use crate::model::{role_weight, Index, Posting};
use crate::tokenize::{parse_query, Term};
use crate::util::{fmt_date, fmt_time, ts_millis, Style};
use anyhow::Result;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Relevance,
    Recent,
}

pub struct SearchOpts {
    pub query: String,
    pub limit: usize,
    /// `user`, `assistant`, `tool` or `all` (None = all).
    pub role: Option<String>,
    /// Substring of the project path or name.
    pub project: Option<String>,
    /// Session id / key prefix.
    pub session: Option<String>,
    /// `claude`, `codex`, `subagent` or `all`.
    pub agent: Option<String>,
    /// Lower bound on message timestamp (epoch ms).
    pub since_ms: Option<i64>,
    /// Force OR across terms.
    pub any: bool,
    pub sort: SortBy,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub doc: u32,
    pub score: f32,
}

/// The result of a search before formatting.
pub struct Outcome {
    pub hits: Vec<Hit>,
    /// Total number of matching messages (before `limit`).
    pub total: usize,
    /// Query terms as lower-cased strings (used for snippets).
    pub terms: Vec<String>,
}

fn intersect_sorted(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

/// Candidate documents for one term: an intersection of the posting lists of
/// its tokens. A term without tokens (pure punctuation) falls back to "all
/// documents" — verification decides.
fn term_candidates(index: &Index, term: &Term) -> Vec<u32> {
    if term.tokens.is_empty() {
        return (0..index.messages.len() as u32).collect();
    }
    let mut lists: Vec<&Vec<Posting>> = Vec::with_capacity(term.tokens.len());
    for tok in &term.tokens {
        match index.postings.get(tok) {
            Some(l) => lists.push(l),
            None => return vec![],
        }
    }
    lists.sort_by_key(|l| l.len());
    let mut cur: Vec<u32> = lists[0].iter().map(|p| p.doc).collect();
    for l in &lists[1..] {
        let docs: Vec<u32> = l.iter().map(|p| p.doc).collect();
        cur = intersect_sorted(&cur, &docs);
        if cur.is_empty() {
            break;
        }
    }
    cur
}

fn doc_passes(index: &Index, doc: usize, opts: &SearchOpts) -> bool {
    let m = &index.messages[doc];
    let Some(s) = index.sessions.get(&m.session_key) else {
        return false;
    };
    if let Some(role) = &opts.role {
        let r = role.to_lowercase();
        if r != "all" && m.role.to_lowercase() != r {
            return false;
        }
    }
    if let Some(p) = &opts.project {
        let p = p.to_lowercase();
        if !s.project.to_lowercase().contains(&p) && !s.project_name.to_lowercase().contains(&p) {
            return false;
        }
    }
    if let Some(sess) = &opts.session {
        if !s.key.starts_with(sess.as_str()) && !s.id.starts_with(sess.as_str()) {
            return false;
        }
    }
    if let Some(agent) = &opts.agent {
        let a = agent.to_lowercase();
        let ok = match a.as_str() {
            "all" => true,
            "claude" | "claude-code" => s.agent == "claude-code",
            "subagent" | "claude-subagent" => s.agent == "claude-subagent",
            "codex" => s.agent == "codex",
            other => s.agent == other,
        };
        if !ok {
            return false;
        }
    }
    if let Some(cut) = opts.since_ms {
        if ts_millis(&m.ts) < cut {
            return false;
        }
    }
    true
}

/// Run a query. Returns ranked hits (truncated to `limit`) and the total
/// number of matching messages.
pub fn search(index: &Index, opts: &SearchOpts) -> Result<Outcome> {
    let q = parse_query(&opts.query, opts.any)?;
    let terms: Vec<String> = q.terms.iter().map(|t| t.text.clone()).collect();
    if q.terms.is_empty() {
        return Ok(Outcome {
            hits: vec![],
            total: 0,
            terms,
        });
    }

    // 1. Candidate docs from the inverted index.
    let term_docs: Vec<Vec<u32>> = q.terms.iter().map(|t| term_candidates(index, t)).collect();
    let mut cand: Vec<u32> = if q.any {
        let mut all: Vec<u32> = term_docs.iter().flatten().copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    } else {
        let mut sets: Vec<&Vec<u32>> = term_docs.iter().collect();
        sets.sort_by_key(|s| s.len());
        let mut cur: Vec<u32> = sets[0].clone();
        for s in &sets[1..] {
            cur = intersect_sorted(&cur, s);
            if cur.is_empty() {
                break;
            }
        }
        cur
    };
    cand.retain(|d| doc_passes(index, *d as usize, opts));

    // 2. Exact, case-insensitive substring verification.
    let mut verified: Vec<u32> = Vec::new();
    for d in cand {
        let lower = index.messages[d as usize].text.to_lowercase();
        let pass_pos = if q.any {
            q.terms.iter().any(|t| lower.contains(&t.text))
        } else {
            q.terms.iter().all(|t| lower.contains(&t.text))
        };
        if !pass_pos {
            continue;
        }
        if q.excludes.iter().any(|t| lower.contains(&t.text)) {
            continue;
        }
        verified.push(d);
    }

    // 3. BM25 over the query tokens (plus a role weight).
    let n_docs = index.messages.len() as f32;
    let avg = if index.avg_len > 0.0 {
        index.avg_len
    } else {
        1.0
    };
    let verified_set: HashSet<u32> = verified.iter().copied().collect();
    let mut scores: HashMap<u32, f32> = verified.iter().map(|d| (*d, 0.0)).collect();
    let mut seen_tokens: HashSet<u64> = HashSet::new();
    let mut q_tokens: Vec<u64> = Vec::new();
    for t in &q.terms {
        for tok in &t.tokens {
            if seen_tokens.insert(*tok) {
                q_tokens.push(*tok);
            }
        }
    }
    for tok in q_tokens {
        let Some(list) = index.postings.get(&tok) else {
            continue;
        };
        let df = list.len() as f32;
        let idf = (((n_docs - df + 0.5) / (df + 0.5)) + 1.0).ln();
        for p in list {
            if !verified_set.contains(&p.doc) {
                continue;
            }
            let dl = index.messages[p.doc as usize].toks.max(1) as f32;
            let tf = p.tf as f32;
            let denom = tf + 1.2 * (1.0 - 0.75 + 0.75 * dl / avg);
            if let Some(sc) = scores.get_mut(&p.doc) {
                *sc += idf * tf * 2.2 / denom;
            }
        }
    }
    let mut hits: Vec<Hit> = verified
        .iter()
        .map(|d| {
            let m = &index.messages[*d as usize];
            let score = scores.get(d).copied().unwrap_or(0.0) * role_weight(&m.role);
            Hit { doc: *d, score }
        })
        .collect();
    match opts.sort {
        SortBy::Relevance => hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    index.messages[b.doc as usize]
                        .ts
                        .cmp(&index.messages[a.doc as usize].ts)
                })
        }),
        SortBy::Recent => hits.sort_by(|a, b| {
            ts_millis(&index.messages[b.doc as usize].ts)
                .cmp(&ts_millis(&index.messages[a.doc as usize].ts))
        }),
    }
    let total = hits.len();
    hits.truncate(opts.limit);
    Ok(Outcome { hits, total, terms })
}

// ---------------------------------------------------------------------------
// Snippets
// ---------------------------------------------------------------------------

struct SnippetParts {
    chars: Vec<char>,
    marks: Vec<(usize, usize)>,
    prefix: bool,
    suffix: bool,
}

fn lower_chars(s: &str) -> Vec<char> {
    s.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

fn build_snippet(text: &str, terms: &[String], max_len: usize) -> SnippetParts {
    let orig: Vec<char> = text.chars().collect();
    let lower = lower_chars(text);
    let n = orig.len();
    if n == 0 {
        return SnippetParts {
            chars: vec![],
            marks: vec![],
            prefix: false,
            suffix: false,
        };
    }

    // Every (non-overlapping) occurrence of any term.
    let mut matches: Vec<(usize, usize)> = Vec::new();
    for t in terms {
        let tc = lower_chars(t);
        if tc.is_empty() || tc.len() > n {
            continue;
        }
        let mut i = 0usize;
        while i + tc.len() <= n {
            if lower[i] == tc[0] && lower[i..i + tc.len()] == tc[..] {
                matches.push((i, tc.len()));
                i += tc.len();
            } else {
                i += 1;
            }
        }
    }
    matches.sort_by_key(|m| m.0);
    let mut clean: Vec<(usize, usize)> = Vec::new();
    for m in matches {
        if clean.last().map(|(s, l)| m.0 >= s + l).unwrap_or(true) {
            clean.push(m);
        }
    }

    let anchor = clean.first().map(|m| m.0).unwrap_or(0);
    let mut start = anchor.saturating_sub(36);
    let mut end = (start + max_len).min(n);
    if let Some(m) = clean.first() {
        if m.0 + m.1 > end {
            end = (m.0 + m.1).min(n);
        }
    }
    if start > 0 {
        let limit = (start + 12).min(anchor);
        if let Some(pos) = (start..limit).find(|&i| orig[i].is_whitespace()) {
            start = pos + 1;
        }
    }

    let mut chars: Vec<char> = Vec::new();
    let mut marks: Vec<(usize, usize)> = Vec::new();
    let mut i = start;
    while i < end {
        if let Some(&(ms, ml)) = clean.iter().find(|(s, _)| *s == i) {
            let mark_start = chars.len();
            let stop = (ms + ml).min(end);
            for &c in &orig[ms..stop] {
                if c.is_whitespace() {
                    if !chars.is_empty() && chars.last() != Some(&' ') {
                        chars.push(' ');
                    }
                } else {
                    chars.push(c);
                }
            }
            let mark_end = chars.len();
            if mark_end > mark_start {
                marks.push((mark_start, mark_end));
            }
            i = stop;
            continue;
        }
        let c = orig[i];
        if c.is_whitespace() {
            if !chars.is_empty() && chars.last() != Some(&' ') {
                chars.push(' ');
            }
        } else {
            chars.push(c);
        }
        i += 1;
    }
    while chars.last() == Some(&' ') {
        chars.pop();
    }
    let len = chars.len();
    for m in &mut marks {
        m.0 = m.0.min(len);
        m.1 = m.1.min(len);
    }
    marks.retain(|(a, b)| b > a);
    SnippetParts {
        chars,
        marks,
        prefix: start > 0,
        suffix: end < n,
    }
}

/// One-line context window around the first match, with matched terms
/// highlighted (ANSI when colour is enabled, `[brackets]` otherwise).
pub fn snippet(text: &str, terms: &[String], max_len: usize, style: &Style) -> String {
    let parts = build_snippet(text, terms, max_len);
    let mut out = String::new();
    if parts.prefix {
        out.push('…');
    }
    let mut pos = 0usize;
    for (ms, me) in &parts.marks {
        let ms = (*ms).min(parts.chars.len());
        let me = (*me).min(parts.chars.len());
        if ms > pos {
            out.extend(&parts.chars[pos..ms]);
        }
        let piece: String = parts.chars[ms..me].iter().collect();
        out.push_str(&style.highlight(&piece));
        pos = me;
    }
    if pos < parts.chars.len() {
        out.extend(&parts.chars[pos..]);
    }
    if parts.suffix {
        out.push('…');
    }
    out
}

/// Same window without any highlight markers (for JSON output).
pub fn snippet_plain(text: &str, terms: &[String], max_len: usize) -> String {
    let parts = build_snippet(text, terms, max_len);
    let mut out = String::new();
    if parts.prefix {
        out.push('…');
    }
    out.extend(&parts.chars);
    if parts.suffix {
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------------------
// Result formatting
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
pub struct SearchResult {
    pub session: String,
    pub id: String,
    pub agent: String,
    pub project: String,
    pub title: Option<String>,
    pub role: String,
    pub ts: String,
    pub idx: u32,
    pub score: f32,
    pub snippet: String,
    pub text: String,
    pub file: String,
    pub models: Vec<String>,
}

/// Build serialisable result rows for the hits.
pub fn results(index: &Index, outcome: &Outcome, snippet_len: usize) -> Vec<SearchResult> {
    let mut out = Vec::new();
    for hit in &outcome.hits {
        let m = &index.messages[hit.doc as usize];
        let Some(s) = index.sessions.get(&m.session_key) else {
            continue;
        };
        out.push(SearchResult {
            session: s.key.clone(),
            id: s.id.clone(),
            agent: s.agent.clone(),
            project: s.project.clone(),
            title: s.title.clone(),
            role: m.role.clone(),
            ts: m.ts.clone(),
            idx: m.idx,
            score: (hit.score * 1000.0).round() / 1000.0,
            snippet: snippet_plain(&m.text, &outcome.terms, snippet_len),
            text: m.text.clone(),
            file: s.file.clone(),
            models: s.models.clone(),
        });
    }
    out
}

/// Human-readable results list.
pub fn render(index: &Index, outcome: &Outcome, opts: &SearchOpts, style: &Style) -> String {
    let mut out = String::new();
    if outcome.hits.is_empty() {
        out.push_str(&format!("{} No messages match.\n", style.yellow("∅")));
        return out;
    }
    let width = outcome.hits.len().to_string().len();
    for (i, hit) in outcome.hits.iter().enumerate() {
        let m = &index.messages[hit.doc as usize];
        let Some(s) = index.sessions.get(&m.session_key) else {
            continue;
        };
        let role = match m.role.as_str() {
            "user" => style.magenta(&m.role),
            "assistant" => style.cyan(&m.role),
            _ => style.dim(&m.role),
        };
        let short = crate::util::short_id(&s.id);
        let agent_tag = match s.agent.as_str() {
            "claude-code" => String::new(),
            "claude-subagent" => style.dim(" · subagent"),
            "codex" => style.dim(" · codex"),
            other => style.dim(&format!(" · {other}")),
        };
        out.push_str(&format!(
            "{}  {}  {}  {}  {}{}\n",
            style.dim(&format!("{:>width$}", i + 1, width = width)),
            style.bold_cyan(&short),
            style.dim(&format!("{} {}", fmt_date(&m.ts), fmt_time(&m.ts))),
            style.green(&s.project_name),
            role,
            agent_tag
        ));
        out.push_str(&format!(
            "    {}\n",
            snippet(&m.text, &outcome.terms, 150, style)
        ));
    }
    let sessions: HashSet<&str> = outcome
        .hits
        .iter()
        .map(|h| index.messages[h.doc as usize].session_key.as_str())
        .collect();
    let footer = format!(
        "{} of {} matching message(s) · {} session(s)",
        outcome.hits.len(),
        outcome.total,
        sessions.len()
    );
    out.push('\n');
    out.push_str(&style.dim(&format!("  {footer}")));
    out.push('\n');
    let _ = opts;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::rebuild_postings;
    use crate::model::{Message, SessionMeta};
    use crate::util::now_rfc3339;

    fn sess(key: &str, id: &str, agent: &str, project: &str) -> SessionMeta {
        SessionMeta {
            key: key.into(),
            id: id.into(),
            agent: agent.into(),
            project: project.into(),
            project_name: crate::util::project_name(project),
            title: Some(format!("Title {id}")),
            started_at: "2026-12-01T10:00:00Z".into(),
            ended_at: "2026-12-01T10:00:00Z".into(),
            models: vec!["model-x".into()],
            git_branch: None,
            file: format!("{id}.jsonl"),
            n_messages: 0,
            n_prompts: 0,
            tokens_in: 0,
            tokens_out: 0,
            first_user_prompt: String::new(),
            resumable: true,
        }
    }

    fn msg(index: &mut Index, key: &str, idx: u32, role: &str, ts: &str, text: &str) {
        index.messages.push(Message {
            session_key: key.into(),
            source: String::new(),
            idx,
            role: role.into(),
            ts: ts.into(),
            text: text.into(),
            toks: 0,
        });
    }

    fn fixture() -> Index {
        let mut index = Index::new();
        index.sessions.insert(
            "claude-code:s1".into(),
            sess("claude-code:s1", "s1", "claude-code", "C:\\work\\alpha"),
        );
        index.sessions.insert(
            "claude-code:s2".into(),
            sess("claude-code:s2", "s2", "claude-code", "C:\\work\\beta"),
        );
        index.sessions.insert(
            "codex:c1".into(),
            sess("codex:c1", "c1", "codex", "/home/u/gamma"),
        );
        msg(
            &mut index,
            "claude-code:s1",
            0,
            "user",
            "2026-12-01T10:00:00Z",
            "当时为什么把 merge 逻辑关掉？",
        );
        msg(
            &mut index,
            "claude-code:s1",
            1,
            "assistant",
            "2026-12-01T10:00:05Z",
            "我们把 merge 关掉是因为 public store 的校验一直失败。",
        );
        msg(
            &mut index,
            "claude-code:s1",
            2,
            "tool",
            "2026-12-01T10:00:06Z",
            "Bash: git status --short",
        );
        msg(
            &mut index,
            "claude-code:s2",
            0,
            "user",
            "2026-12-02T09:00:00Z",
            "Add a cache layer for legacy merge results",
        );
        msg(
            &mut index,
            "codex:c1",
            0,
            "assistant",
            "2026-11-20T08:00:00Z",
            "The merge pipeline should retry on transient errors.",
        );
        rebuild_postings(&mut index);
        index
    }

    fn opts(q: &str) -> SearchOpts {
        SearchOpts {
            query: q.into(),
            limit: 10,
            role: None,
            project: None,
            session: None,
            agent: None,
            since_ms: None,
            any: false,
            sort: SortBy::Relevance,
        }
    }

    fn docs(index: &Index, o: &SearchOpts) -> Vec<u32> {
        search(index, o)
            .unwrap()
            .hits
            .iter()
            .map(|h| h.doc)
            .collect()
    }

    #[test]
    fn chinese_substring_query() {
        let index = fixture();
        let o = opts("为什么");
        let outcome = search(&index, &o).unwrap();
        assert_eq!(outcome.total, 1);
        assert_eq!(outcome.hits[0].doc, 0);
        // "为什么把" is 4 chars and appears only in doc 0
        assert_eq!(docs(&index, &opts("\"为什么把\"")), vec![0]);
    }

    #[test]
    fn and_semantics_and_exact_substring() {
        let index = fixture();
        // both terms must appear in the same message
        let o = opts("merge 校验");
        let outcome = search(&index, &o).unwrap();
        assert_eq!(outcome.total, 1);
        assert_eq!(outcome.hits[0].doc, 1);

        // two words in different messages do not match
        assert!(search(&index, &opts("cache transient"))
            .unwrap()
            .hits
            .is_empty());

        // exact substring: "mergex" is not a match even though the token "merge" exists
        assert!(search(&index, &opts("mergex")).unwrap().hits.is_empty());
    }

    #[test]
    fn or_and_exclusion() {
        let index = fixture();
        let o = SearchOpts {
            any: true,
            ..opts("transient cache")
        };
        let got = docs(&index, &o);
        assert!(got.contains(&3) && got.contains(&4) && !got.contains(&0));

        let got = docs(&index, &opts("merge -legacy"));
        assert!(!got.contains(&3));
        assert!(got.contains(&1));
        assert!(got.contains(&4));
    }

    #[test]
    fn filters() {
        let index = fixture();
        let mut o = opts("merge");
        o.agent = Some("codex".into());
        assert_eq!(docs(&index, &o), vec![4]);

        let mut o = opts("merge");
        o.role = Some("user".into());
        let got = docs(&index, &o);
        assert!(got.contains(&0) && got.contains(&3) && !got.contains(&1));

        let mut o = opts("merge");
        o.project = Some("beta".into());
        assert_eq!(docs(&index, &o), vec![3]);

        let mut o = opts("merge");
        o.session = Some("claude-code:s1".into());
        let got = docs(&index, &o);
        assert!(got.contains(&0) && got.contains(&1) && !got.contains(&4));

        let mut o = opts("merge");
        o.since_ms = Some(ts_millis("2026-12-01T12:00:00Z"));
        assert_eq!(docs(&index, &o), vec![3]);
    }

    #[test]
    fn role_weight_prefers_user_messages() {
        let mut index = Index::new();
        index.sessions.insert(
            "claude-code:u".into(),
            sess("claude-code:u", "u", "claude-code", "/w/a"),
        );
        index.sessions.insert(
            "claude-code:a".into(),
            sess("claude-code:a", "a", "claude-code", "/w/b"),
        );
        msg(
            &mut index,
            "claude-code:u",
            0,
            "user",
            "2026-12-01T10:00:00Z",
            "merge pipeline retry",
        );
        msg(
            &mut index,
            "claude-code:a",
            0,
            "assistant",
            "2026-12-01T10:00:00Z",
            "merge pipeline retry",
        );
        rebuild_postings(&mut index);
        let out = search(&index, &opts("merge")).unwrap();
        assert_eq!(out.hits.len(), 2);
        assert_eq!(out.hits[0].doc, 0);
        assert!(out.hits[0].score > out.hits[1].score);
    }

    #[test]
    fn limit_and_recent_sort() {
        let index = fixture();
        let mut o = opts("merge");
        o.limit = 2;
        let outcome = search(&index, &o).unwrap();
        assert_eq!(outcome.hits.len(), 2);
        assert_eq!(outcome.total, 4);

        let mut o = SearchOpts {
            sort: SortBy::Recent,
            ..opts("merge")
        };
        o.limit = 10;
        let got = docs(&index, &o);
        assert_eq!(got[0], 3); // 2026-12-02T09:00 (newest)
        assert_eq!(got[got.len() - 1], 4); // 2026-11-20
    }

    #[test]
    fn snippet_marks_terms_for_ascii_and_cjk() {
        let style = Style { enabled: false };
        let s = snippet(
            "我们把 merge 关掉是因为 public store 的校验一直失败。",
            &["merge".to_string()],
            80,
            &style,
        );
        assert!(s.contains("[merge]"), "got: {s}");
        let s = snippet(
            "当时为什么把 merge 逻辑关掉？",
            &["为什么".to_string()],
            80,
            &style,
        );
        assert!(s.contains("[为什么]"), "got: {s}");
        let plain = snippet_plain("abcdef ghi", &["ghi".to_string()], 80);
        assert_eq!(plain, "abcdef ghi");
    }

    #[test]
    fn snippet_collapses_whitespace_and_clips() {
        let long = format!("{} needle {}", "x ".repeat(120), "y ".repeat(120));
        let s = snippet_plain(&long, &["needle".to_string()], 80);
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert!(s.contains(" needle "));
        assert!(!s.contains('\n'));
        assert!(s.chars().count() < 110);
    }

    #[test]
    fn results_are_serialisable() {
        let index = fixture();
        let outcome = search(&index, &opts("merge")).unwrap();
        let rows = results(&index, &outcome, 120);
        assert!(!rows.is_empty());
        let j = serde_json::to_value(&rows).unwrap();
        assert!(j[0]["snippet"].is_string());
        assert!(j[0]["session"]
            .as_str()
            .unwrap()
            .starts_with("claude-code:"));
    }

    #[test]
    fn render_contains_header_and_footer() {
        let index = fixture();
        let o = opts("merge");
        let outcome = search(&index, &o).unwrap();
        let style = Style { enabled: false };
        let text = render(&index, &outcome, &o, &style);
        assert!(text.contains("user"));
        assert!(text.contains("matching message(s)"));
        let _ = now_rfc3339();
    }
}
