//! Tokenisation and query parsing.
//!
//! `lore` promises *substring* search (case-insensitive), for English, code and
//! Chinese alike. To make that fast, text is indexed as overlapping character
//! n-grams:
//!
//! * every word of alphanumeric characters becomes its overlapping **trigrams**
//!   (`retrying` → `ret`, `etr`, `try`, `tryi`, `ryin`, `ying`); words shorter
//!   than 3 characters produce no tokens;
//! * runs of CJK characters become **unigrams + bigrams**
//!   (`为什么` → `为` `什` `么` `为什` `什么`).
//!
//! Tokens only narrow the candidate set. Whether a document really matches is
//! decided afterwards by an exact, case-insensitive substring check of the
//! query term — so `retry` finds `retrying`, `merge` finds `merger`, and
//! `当时为什么` is found as a phrase. Terms without any token (one or two
//! characters, pure punctuation) fall back to scanning all documents.
//!
//! Production code works on 64-bit FNV-1a token hashes (`token_hashes`): no
//! per-token strings are allocated, which makes re-indexing faster. A hash
//! collision can only add a candidate document, never hide or invent a match,
//! because the substring verification is exact.

use anyhow::{bail, Result};

/// CJK ideographs, kana and hangul — scripts that are written without spaces.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF      // Hiragana, Katakana
        | 0x3400..=0x4DBF    // CJK Extension A
        | 0x4E00..=0x9FFF    // CJK Unified Ideographs
        | 0xF900..=0xFAFF    // CJK Compatibility Ideographs
        | 0xAC00..=0xD7AF    // Hangul Syllables
        | 0x20000..=0x2FA1F  // CJK Extensions B-F
    )
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv(bytes: &[u8], mut h: u64) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn hash_char(c: char) -> u64 {
    let mut buf = [0u8; 4];
    fnv(c.encode_utf8(&mut buf).as_bytes(), FNV_OFFSET)
}

/// Hash of a single, already lower-cased token string. Equal to the hash the
/// tokenizer assigns to that token.
#[cfg(test)]
pub fn token_hash(token: &str) -> u64 {
    fnv(token.as_bytes(), FNV_OFFSET)
}

fn flush_word_hashes(word: &mut Vec<char>, out: &mut Vec<u64>) {
    if word.len() >= 3 {
        for w in word.windows(3) {
            let mut h = FNV_OFFSET;
            let mut buf = [0u8; 4];
            for c in w {
                h = fnv(c.encode_utf8(&mut buf).as_bytes(), h);
            }
            out.push(h);
        }
    }
    word.clear();
}

fn flush_cjk_hashes(cjk: &mut Vec<char>, out: &mut Vec<u64>) {
    for &c in cjk.iter() {
        out.push(hash_char(c));
    }
    for pair in cjk.windows(2) {
        let mut h = hash_char(pair[0]);
        let mut buf = [0u8; 4];
        h = fnv(pair[1].encode_utf8(&mut buf).as_bytes(), h);
        out.push(h);
    }
    cjk.clear();
}

/// Tokenise text into 64-bit token hashes (the production path).
pub fn token_hashes(text: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let mut word: Vec<char> = Vec::new();
    let mut cjk: Vec<char> = Vec::new();
    for c in text.chars() {
        if is_cjk(c) {
            flush_word_hashes(&mut word, &mut out);
            cjk.push(c);
        } else if c.is_alphanumeric() {
            if !cjk.is_empty() {
                flush_cjk_hashes(&mut cjk, &mut out);
            }
            for lc in c.to_lowercase() {
                word.push(lc);
            }
        } else {
            flush_word_hashes(&mut word, &mut out);
            if !cjk.is_empty() {
                flush_cjk_hashes(&mut cjk, &mut out);
            }
        }
    }
    flush_word_hashes(&mut word, &mut out);
    if !cjk.is_empty() {
        flush_cjk_hashes(&mut cjk, &mut out);
    }
    out
}

/// Tokenise text into readable token strings. Same token boundaries as
/// [`token_hashes`]; used by tests and useful for documentation/debugging.
#[cfg(test)]
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Vec<char> = Vec::new();
    let mut cjk: Vec<char> = Vec::new();
    for c in text.chars() {
        if is_cjk(c) {
            push_word_trigrams(&mut word, &mut out);
            cjk.push(c);
        } else if c.is_alphanumeric() {
            if !cjk.is_empty() {
                push_cjk_strings(&mut cjk, &mut out);
            }
            for lc in c.to_lowercase() {
                word.push(lc);
            }
        } else {
            push_word_trigrams(&mut word, &mut out);
            if !cjk.is_empty() {
                push_cjk_strings(&mut cjk, &mut out);
            }
        }
    }
    push_word_trigrams(&mut word, &mut out);
    if !cjk.is_empty() {
        push_cjk_strings(&mut cjk, &mut out);
    }
    out
}

#[cfg(test)]
fn push_word_trigrams(word: &mut Vec<char>, out: &mut Vec<String>) {
    if word.len() >= 3 {
        for w in word.windows(3) {
            let mut s = String::with_capacity(12);
            for c in w {
                s.push(*c);
            }
            out.push(s);
        }
    }
    word.clear();
}

#[cfg(test)]
fn push_cjk_strings(cjk: &mut Vec<char>, out: &mut Vec<String>) {
    for &c in cjk.iter() {
        out.push(c.to_string());
    }
    for pair in cjk.windows(2) {
        let mut s = String::with_capacity(8);
        s.push(pair[0]);
        s.push(pair[1]);
        out.push(s);
    }
    cjk.clear();
}

fn dedup_hashes(v: Vec<u64>) -> Vec<u64> {
    let mut seen = std::collections::HashSet::new();
    v.into_iter().filter(|t| seen.insert(*t)).collect()
}

/// One query term (a word or a quoted phrase).
#[derive(Debug, Clone, PartialEq)]
pub struct Term {
    /// Lower-cased term text. Matching is `haystack.contains(text)`.
    pub text: String,
    /// Token hashes of the term (deduplicated), used to find candidates.
    /// Empty for terms shorter than 3 characters outside CJK — those are
    /// verified by scanning all documents.
    pub tokens: Vec<u64>,
}

/// A parsed query.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub terms: Vec<Term>,
    pub excludes: Vec<Term>,
    /// `true` when terms are OR-ed (`--any` or an explicit `OR`).
    pub any: bool,
}

/// Parse a query string.
///
/// * whitespace separates terms, `"double quotes"` keep a phrase together
/// * `-term` or `-"a phrase"` excludes
/// * a bare `OR` (or `|`) switches the query to OR mode
pub fn parse_query(input: &str, force_any: bool) -> Result<Query> {
    if input.trim().is_empty() {
        bail!("empty query");
    }
    // (text, negated)
    let mut raw: Vec<(String, bool)> = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut negate = false;
    let mut started = false;

    for c in input.chars() {
        if in_quote {
            if c == '"' {
                in_quote = false;
            } else {
                cur.push(c);
            }
            continue;
        }
        match c {
            '"' => {
                in_quote = true;
                started = true;
            }
            c if c.is_whitespace() => {
                if started {
                    raw.push((std::mem::take(&mut cur), negate));
                    negate = false;
                    started = false;
                }
            }
            '-' if !started => {
                negate = true;
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started && !cur.is_empty() {
        raw.push((cur, negate));
    }

    let mut q = Query {
        any: force_any,
        ..Default::default()
    };
    for (text, negated) in raw {
        let lower = text.to_lowercase();
        let trimmed = lower.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !negated && (trimmed == "or" || trimmed == "|") {
            q.any = true;
            continue;
        }
        let term = Term {
            text: trimmed.to_string(),
            tokens: dedup_hashes(token_hashes(trimmed)),
        };
        if negated {
            q.excludes.push(term);
        } else {
            q.terms.push(term);
        }
    }
    if q.terms.is_empty() && q.excludes.is_empty() {
        bail!("empty query — nothing to search for");
    }
    Ok(q)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hashes_of(tokens: &[&str]) -> Vec<u64> {
        tokens.iter().map(|t| token_hash(t)).collect()
    }

    #[test]
    fn tokenizes_ascii_words_as_trigrams() {
        assert_eq!(
            tokenize("Fix the submit_with_retry() bug!"),
            vec![
                "fix", "the", "sub", "ubm", "bmi", "mit", "wit", "ith", "ret", "etr", "try", "bug"
            ]
        );
        assert_eq!(tokenize("A1B2"), vec!["a1b", "1b2"]);
        // words shorter than 3 characters produce no tokens
        assert_eq!(tokenize("go a x"), Vec::<String>::new());
        assert_eq!(tokenize("   "), Vec::<String>::new());
        // substring semantics: "merger" carries the trigrams of "merge"
        let merger = tokenize("merger");
        for t in ["mer", "erg", "rge"] {
            assert!(merger.contains(&t.to_string()));
        }
    }

    #[test]
    fn tokenizes_cjk_as_unigrams_and_bigrams() {
        assert_eq!(tokenize("为什么"), vec!["为", "什", "么", "为什", "什么"]);
        assert_eq!(tokenize("为什么?"), vec!["为", "什", "么", "为什", "什么"]);
        assert_eq!(
            tokenize("合并retry逻辑"),
            vec!["合", "并", "合并", "ret", "etr", "try", "逻", "辑", "逻辑"]
        );
        assert_eq!(tokenize("好"), vec!["好"]);
    }

    #[test]
    fn hashes_match_the_string_tokenizer() {
        for sample in [
            "Fix the submit_with_retry() bug!",
            "当时为什么把 merge 逻辑关掉？",
            "合并retry逻辑",
            "好",
            "CamelCase_and_123",
            "go a x",
            "!!!",
        ] {
            let expect: Vec<u64> = tokenize(sample).iter().map(|t| token_hash(t)).collect();
            assert_eq!(token_hashes(sample), expect, "sample: {sample}");
        }
    }

    #[test]
    fn parses_queries() {
        let q = parse_query("merge 逻辑", false).unwrap();
        assert!(!q.any);
        assert_eq!(q.terms.len(), 2);
        assert_eq!(q.terms[0].text, "merge");
        assert_eq!(q.terms[0].tokens, hashes_of(&["mer", "erg", "rge"]));
        assert_eq!(q.terms[1].tokens, hashes_of(&["逻", "辑", "逻辑"]));

        let q = parse_query("\"public store\" -legacy", false).unwrap();
        assert_eq!(q.terms.len(), 1);
        assert_eq!(q.terms[0].text, "public store");
        assert_eq!(
            q.terms[0].tokens,
            hashes_of(&["pub", "ubl", "bli", "lic", "sto", "tor", "ore"])
        );
        assert_eq!(q.excludes.len(), 1);
        assert_eq!(q.excludes[0].text, "legacy");

        let q = parse_query("foo OR bar", false).unwrap();
        assert!(q.any);
        assert_eq!(q.terms.len(), 2);

        let q = parse_query("foo bar", true).unwrap();
        assert!(q.any);

        // short terms have no tokens: they are verified by scanning
        let q = parse_query("go", false).unwrap();
        assert!(q.terms[0].tokens.is_empty());

        assert!(parse_query("   ", false).is_err());
        assert!(parse_query("-\"\"", false).is_err());
    }

    #[test]
    fn hyphen_inside_a_word_is_kept() {
        let q = parse_query("submit-with-retry", false).unwrap();
        assert_eq!(q.terms[0].text, "submit-with-retry");
        assert_eq!(
            q.terms[0].tokens,
            hashes_of(&["sub", "ubm", "bmi", "mit", "wit", "ith", "ret", "etr", "try"])
        );
    }
}
