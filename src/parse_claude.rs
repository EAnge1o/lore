//! Parser for Claude Code session transcripts (`~/.claude/projects/**/*.jsonl`).
//!
//! Claude Code stores one JSONL file per session (plus one per subagent under
//! `<session>/subagents/…`). Records we care about:
//!
//! * `type: "user"` with string content, or an array of `text` blocks (records
//!   containing `tool_result` blocks are tool output, not prompts; records with
//!   `isMeta: true` are harness bookkeeping)
//! * `type: "assistant"` with `message.content[]` blocks: `text`, `tool_use`
//!   (summarised as `Name: target`) and `thinking` (skipped)
//! * `type: "custom-title"` / sibling `custom-title.json` for the session title
//! * `sessionId`, `cwd`, `gitBranch`, `agentId`, `message.model`, `message.usage`

use crate::model::{Message, ParsedFile, SessionMeta};
use crate::util::{normalize_ws, truncate_chars, ts_millis};
use anyhow::{Context, Result};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

struct Builder {
    messages: Vec<Message>,
    idx: u32,
    source: String,
}

impl Builder {
    fn push(&mut self, role: &str, ts: &str, text: &str) {
        self.messages.push(Message {
            session_key: String::new(),
            source: self.source.clone(),
            idx: self.idx,
            role: role.to_string(),
            ts: ts.to_string(),
            text: text.to_string(),
            toks: 0,
        });
        self.idx += 1;
    }
}

fn track_time(started: &mut Option<(i64, String)>, ended: &mut Option<(i64, String)>, ts: &str) {
    if ts.is_empty() {
        return;
    }
    let ms = ts_millis(ts);
    if ms == 0 {
        return;
    }
    match started {
        Some((m, _)) if *m <= ms => {}
        _ => *started = Some((ms, ts.to_string())),
    }
    match ended {
        Some((m, _)) if *m >= ms => {}
        _ => *ended = Some((ms, ts.to_string())),
    }
}

/// Summarise a Claude Code tool call as `Name: target` for the `tool` role.
pub fn tool_summary(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let target: Option<String> = match name {
        "Bash" | "bash" => s("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => {
            s("file_path").or_else(|| s("notebook_path"))
        }
        "Grep" => s("pattern"),
        "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Task" | "Agent" => s("description").or_else(|| s("prompt")),
        _ => None,
    };
    let raw = match target {
        Some(t) => t,
        None => {
            if input.is_null() || input.as_object().map(|o| o.is_empty()).unwrap_or(false) {
                String::new()
            } else {
                input.to_string()
            }
        }
    };
    truncate_chars(&normalize_ws(&raw), 240)
}

fn read_custom_title_file(path: &Path) -> Option<String> {
    // <proj>/<session-id>.jsonl  ->  <proj>/<session-id>/custom-title.json
    let dir = path.with_extension("");
    let f = std::fs::File::open(dir.join("custom-title.json")).ok()?;
    let v: Value = serde_json::from_reader(f).ok()?;
    let t = v.get("customTitle").and_then(Value::as_str)?.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn user_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Array(blocks) => {
            if blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return None;
            }
            let parts: Vec<&str> = blocks
                .iter()
                .filter_map(|b| {
                    if b.get("type").and_then(Value::as_str) == Some("text") {
                        b.get("text").and_then(Value::as_str)
                    } else {
                        None
                    }
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                let t = parts.join("\n");
                let t = t.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            }
        }
        _ => None,
    }
}

/// Parse one Claude Code transcript file.
pub fn parse_claude(path: &Path, subagent: bool) -> Result<Option<ParsedFile>> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut buf = String::new();

    let mut session_id = String::new();
    let mut agent_id = String::new();
    let mut cwd = String::new();
    let mut branch: Option<String> = None;
    let mut title: Option<String> = None;
    let mut summary_title: Option<String> = None;
    let mut models: Vec<String> = Vec::new();
    let mut tokens_in = 0u64;
    let mut tokens_out = 0u64;
    let mut first_user: Option<String> = None;
    let mut started: Option<(i64, String)> = None;
    let mut ended: Option<(i64, String)> = None;
    let mut b = Builder {
        messages: Vec::new(),
        idx: 0,
        source: path.to_string_lossy().into_owned(),
    };

    loop {
        buf.clear();
        let n = reader.read_line(&mut buf)?;
        if n == 0 {
            break;
        }
        let line = buf.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        if session_id.is_empty() {
            if let Some(s) = v.get("sessionId").and_then(Value::as_str) {
                session_id = s.to_string();
            }
        }
        if cwd.is_empty() {
            if let Some(c) = v.get("cwd").and_then(Value::as_str) {
                cwd = c.to_string();
            }
        }
        if branch.is_none() {
            if let Some(br) = v.get("gitBranch").and_then(Value::as_str) {
                branch = Some(br.to_string());
            }
        }
        if agent_id.is_empty() {
            if let Some(a) = v.get("agentId").and_then(Value::as_str) {
                agent_id = a.to_string();
            }
        }
        let ts = v.get("timestamp").and_then(Value::as_str).unwrap_or("");

        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "custom-title" => {
                if let Some(t) = v.get("customTitle").and_then(Value::as_str) {
                    let t = t.trim();
                    if !t.is_empty() {
                        title = Some(t.to_string());
                    }
                }
            }
            "summary" => {
                if let Some(t) = v.get("summary").and_then(Value::as_str) {
                    let t = t.trim();
                    if !t.is_empty() {
                        summary_title = Some(t.to_string());
                    }
                }
            }
            "user" => {
                if v.get("isMeta").and_then(Value::as_bool).unwrap_or(false) {
                    continue;
                }
                let Some(content) = v.get("message").and_then(|m| m.get("content")) else {
                    continue;
                };
                let Some(text) = user_text(content) else {
                    continue;
                };
                track_time(&mut started, &mut ended, ts);
                if first_user.is_none() {
                    first_user = Some(text.clone());
                }
                b.push("user", ts, &text);
            }
            "assistant" => {
                let Some(m) = v.get("message") else {
                    continue;
                };
                if let Some(model) = m.get("model").and_then(Value::as_str) {
                    if !models.iter().any(|x| x == model) {
                        models.push(model.to_string());
                    }
                }
                if let Some(u) = m.get("usage") {
                    let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                    tokens_in += g("input_tokens")
                        + g("cache_creation_input_tokens")
                        + g("cache_read_input_tokens");
                    tokens_out += g("output_tokens");
                }
                let Some(blocks) = m.get("content").and_then(Value::as_array) else {
                    continue;
                };
                for block in blocks {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            if let Some(t) = block.get("text").and_then(Value::as_str) {
                                let t = t.trim();
                                if !t.is_empty() {
                                    track_time(&mut started, &mut ended, ts);
                                    b.push("assistant", ts, t);
                                }
                            }
                        }
                        "tool_use" => {
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let input = block.get("input").cloned().unwrap_or(Value::Null);
                            let target = tool_summary(name, &input);
                            let text = if target.is_empty() {
                                name.to_string()
                            } else {
                                format!("{name}: {target}")
                            };
                            track_time(&mut started, &mut ended, ts);
                            b.push("tool", ts, &text);
                        }
                        _ => {} // thinking and unknown blocks are skipped
                    }
                }
            }
            _ => {}
        }
    }

    if session_id.is_empty() {
        // fall back to the file stem (usually the session UUID)
        session_id = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    if session_id.is_empty() && b.messages.is_empty() {
        return Ok(None);
    }

    // Title precedence: explicit custom title → custom-title.json → summary → first prompt.
    let title = title
        .or_else(|| {
            if subagent {
                None
            } else {
                read_custom_title_file(path)
            }
        })
        .or(summary_title)
        .or_else(|| {
            first_user
                .as_deref()
                .map(|p| truncate_chars(&normalize_ws(p), 80))
        });

    let key = if subagent {
        let part = if agent_id.is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            agent_id.clone()
        };
        format!("claude-subagent:{session_id}#{part}")
    } else {
        format!("claude-code:{session_id}")
    };

    let n_prompts = b.messages.iter().filter(|m| m.role == "user").count() as u32;
    let n_messages = b.messages.len() as u32;
    for m in &mut b.messages {
        m.session_key = key.clone();
    }

    let session = SessionMeta {
        key,
        id: session_id,
        agent: if subagent {
            "claude-subagent".into()
        } else {
            "claude-code".into()
        },
        project: cwd.clone(),
        project_name: crate::util::project_name(&cwd),
        title,
        started_at: started.map(|x| x.1).unwrap_or_default(),
        ended_at: ended.map(|x| x.1).unwrap_or_default(),
        models,
        git_branch: branch,
        file: path.to_string_lossy().into_owned(),
        n_messages,
        n_prompts,
        tokens_in,
        tokens_out,
        first_user_prompt: first_user
            .map(|p| truncate_chars(&normalize_ws(&p), 400))
            .unwrap_or_default(),
        resumable: !subagent,
    };

    Ok(Some(ParsedFile {
        session: Some(session),
        messages: b.messages,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_tmp(name: &str, lines: &[Value]) -> (crate::testutil::TempDir, std::path::PathBuf) {
        let dir = crate::testutil::TempDir::new();
        let p = dir.path().join(name);
        let body = lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&p, body).unwrap();
        (dir, p)
    }

    #[test]
    fn parses_user_assistant_tool_and_metadata() {
        let lines = vec![
            json!({"type":"user","sessionId":"sess-1","cwd":"C:\\work\\proj","gitBranch":"main","timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":"Fix the retry bug"}}),
            json!({"type":"assistant","sessionId":"sess-1","timestamp":"2026-12-01T10:00:05Z","message":{"model":"claude-opus-5-6","content":[
                {"type":"thinking","thinking":"secret reasoning"},
                {"type":"text","text":"Sure, let me look."},
                {"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"C:\\work\\proj\\src\\retry.rs","old_string":"a","new_string":"b"}}
            ],"usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":50}}}),
            json!({"type":"user","sessionId":"sess-1","timestamp":"2026-12-01T10:00:06Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}),
            json!({"type":"custom-title","sessionId":"sess-1","customTitle":"Retry backoff fix"}),
            json!({"type":"assistant","sessionId":"sess-1","timestamp":"2026-12-01T10:01:00Z","message":{"model":"claude-opus-5-6","content":[{"type":"text","text":"Done."}]}}),
            json!({"type":"file-history-snapshot","sessionId":"sess-1","snapshot":"..."}),
        ];
        let (_d, p) = write_tmp("sess-1.jsonl", &lines);
        let parsed = parse_claude(&p, false).unwrap().unwrap();
        let s = parsed.session.unwrap();
        assert_eq!(s.key, "claude-code:sess-1");
        assert_eq!(s.id, "sess-1");
        assert_eq!(s.agent, "claude-code");
        assert_eq!(s.project, "C:\\work\\proj");
        assert_eq!(s.project_name, "proj");
        assert_eq!(s.title.as_deref(), Some("Retry backoff fix"));
        assert_eq!(s.git_branch.as_deref(), Some("main"));
        assert_eq!(s.models, vec!["claude-opus-5-6"]);
        assert_eq!(s.tokens_in, 1110);
        assert_eq!(s.tokens_out, 50);
        assert_eq!(s.n_prompts, 1);
        assert!(s.resumable);
        assert_eq!(s.started_at, "2026-12-01T10:00:00Z");
        assert_eq!(s.ended_at, "2026-12-01T10:01:00Z");

        // messages: user, assistant text, tool summary, assistant text (tool_result + thinking skipped)
        assert_eq!(parsed.messages.len(), 4);
        assert_eq!(parsed.messages[0].role, "user");
        assert_eq!(parsed.messages[0].text, "Fix the retry bug");
        assert_eq!(parsed.messages[1].role, "assistant");
        assert_eq!(parsed.messages[2].role, "tool");
        assert_eq!(
            parsed.messages[2].text,
            "Edit: C:\\work\\proj\\src\\retry.rs"
        );
        assert!(parsed
            .messages
            .iter()
            .all(|m| m.session_key == "claude-code:sess-1"));
        assert!(parsed
            .messages
            .iter()
            .all(|m| !m.text.contains("secret reasoning")));
    }

    #[test]
    fn title_falls_back_to_first_prompt_and_custom_title_json() {
        let lines = vec![
            json!({"type":"user","sessionId":"s2","cwd":"/home/u/demo","timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":"  Optimize   the merge\n pipeline please  "}}),
        ];
        let (_d, p) = write_tmp("s2.jsonl", &lines);
        let parsed = parse_claude(&p, false).unwrap().unwrap();
        let s = parsed.session.unwrap();
        assert_eq!(
            s.title.as_deref(),
            Some("Optimize the merge pipeline please")
        );
        assert_eq!(s.first_user_prompt, "Optimize the merge pipeline please");

        // custom-title.json next to the transcript
        let dir = p.with_extension("");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("custom-title.json"),
            r#"{"customTitle":"From the sidecar"}"#,
        )
        .unwrap();
        let parsed = parse_claude(&p, false).unwrap().unwrap();
        assert_eq!(
            parsed.session.unwrap().title.as_deref(),
            Some("From the sidecar")
        );
    }

    #[test]
    fn subagent_files_get_their_own_key() {
        let lines = vec![
            json!({"type":"user","sessionId":"parent-1","agentId":"a1f0","isSidechain":true,"cwd":"/w/proj","timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":"Search the docs"}}),
            json!({"type":"user","sessionId":"parent-1","agentId":"a1f0","isMeta":true,"message":{"role":"user","content":"harness note"}}),
        ];
        let (_d, p) = write_tmp("agent-a1f0.jsonl", &lines);
        let parsed = parse_claude(&p, true).unwrap().unwrap();
        let s = parsed.session.unwrap();
        assert_eq!(s.key, "claude-subagent:parent-1#a1f0");
        assert_eq!(s.id, "parent-1");
        assert_eq!(s.agent, "claude-subagent");
        assert!(!s.resumable);
        assert_eq!(parsed.messages.len(), 1);
        assert_eq!(parsed.messages[0].text, "Search the docs");
    }

    #[test]
    fn tool_summary_picks_the_useful_field() {
        assert_eq!(
            tool_summary(
                "Bash",
                &json!({"command":"git status\nls","description":"x"})
            ),
            "git status ls"
        );
        assert_eq!(
            tool_summary("Grep", &json!({"pattern":"fn main"})),
            "fn main"
        );
        assert_eq!(tool_summary("mcp__foo__bar", &json!({"a":1})), "{\"a\":1}");
        assert_eq!(
            tool_summary("Task", &json!({"description":"Investigate"})),
            "Investigate"
        );
    }
}
