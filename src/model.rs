//! On-disk data model: sessions, messages, postings and the index root.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Bump when the layout of [`Index`] changes incompatibly; old indexes are
/// rebuilt from the source files automatically.
pub const INDEX_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Index {
    pub version: u32,
    pub built_at: String,
    /// Source file path -> stat state + the session keys it produced.
    pub sources: BTreeMap<String, SourceState>,
    /// Session key -> metadata. Keys are `"<agent>:<id>"` (plus `#<agentId>`
    /// for Claude Code subagent transcripts).
    pub sessions: BTreeMap<String, SessionMeta>,
    /// Document table; the position in this vector is the `doc` id used by
    /// postings.
    pub messages: Vec<Message>,
    /// token hash -> postings, sorted by doc id.
    pub postings: HashMap<u64, Vec<Posting>>,
    /// Average token count per message, for BM25.
    pub avg_len: f32,
    /// True when messages changed after the last postings rebuild.
    #[serde(default)]
    pub postings_dirty: bool,
}

impl Index {
    pub fn new() -> Index {
        Index {
            version: INDEX_VERSION,
            postings_dirty: false,
            ..Default::default()
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SourceState {
    pub size: u64,
    pub mtime_ms: i64,
    pub keys: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SessionMeta {
    /// Unique storage key, e.g. `claude-code:0389f889-…` or `codex:01a2885b-…`.
    pub key: String,
    /// Raw agent session id (what `--resume` / `resume` takes).
    pub id: String,
    /// `claude-code`, `claude-subagent` or `codex`.
    pub agent: String,
    /// Project working directory recorded by the agent.
    pub project: String,
    pub project_name: String,
    pub title: Option<String>,
    pub started_at: String,
    pub ended_at: String,
    pub models: Vec<String>,
    pub git_branch: Option<String>,
    /// Transcript file path.
    pub file: String,
    pub n_messages: u32,
    pub n_prompts: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub first_user_prompt: String,
    /// Whether `lore resume` knows how to continue this session.
    pub resumable: bool,
}

impl SessionMeta {
    pub fn model_list(&self) -> String {
        if self.models.is_empty() {
            "unknown".into()
        } else {
            self.models.join(", ")
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Message {
    pub session_key: String,
    /// Transcript file that produced this message (used to drop a file's
    /// messages without touching other files of the same session).
    pub source: String,
    /// Position within the session (0-based).
    pub idx: u32,
    /// `user`, `assistant` or `tool`.
    pub role: String,
    pub ts: String,
    pub text: String,
    /// Token count (for BM25 document length).
    pub toks: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Posting {
    pub doc: u32,
    pub tf: u32,
}

/// One parsed source file.
#[derive(Debug, Default)]
pub struct ParsedFile {
    pub session: Option<SessionMeta>,
    pub messages: Vec<Message>,
}

pub fn role_weight(role: &str) -> f32 {
    match role {
        "user" => 1.25,
        "assistant" => 1.0,
        "tool" => 0.75,
        _ => 1.0,
    }
}
