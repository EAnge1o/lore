//! Parser for Codex session rollouts (`~/.codex/sessions/**/rollout-*.jsonl[.zst]`).
//!
//! A rollout is a JSONL stream of records:
//!
//! * `session_meta` — session id, cwd, git info
//! * `turn_context` — the model of a turn
//! * `response_item` → `message` (role `user` / `assistant` / `developer`),
//!   `function_call` (e.g. `exec_command` with a shell command),
//!   `custom_tool_call` (e.g. `apply_patch` with a patch)
//! * everything else (`event_msg`, `world_state`, `token_usage_record`,
//!   `reasoning`, `*_output`, …) is skipped.
//!
//! Lines are decoded into a small typed struct with `serde`; fields we do not
//! need (`function_call_output` bodies, `world_state`, …) are skipped without
//! being materialised, which keeps re-indexing of multi-megabyte rollouts fast.
//!
//! Older rollouts are zstd-compressed (`.jsonl.zst`). They are decoded with
//! the pure-Rust `ruzstd` crate, including streams built from several
//! concatenated frames.

use crate::model::{Message, ParsedFile, SessionMeta};
use crate::util::{normalize_ws, truncate_chars, ts_millis};
use anyhow::{Context, Result};
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use serde::Deserialize;
use serde_json::Value;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// A reader for streams that contain one or more concatenated zstd frames.
struct MultiFrameReader<R: Read> {
    src: R,
    dec: Option<FrameDecoder>,
    done: bool,
}

impl<R: Read> MultiFrameReader<R> {
    fn new(src: R) -> Self {
        MultiFrameReader {
            src,
            dec: None,
            done: false,
        }
    }
}

fn skip_bytes<R: Read>(src: &mut R, mut n: u64) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    while n > 0 {
        let want = n.min(buf.len() as u64) as usize;
        let got = src.read(&mut buf[..want])?;
        if got == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated zstd stream",
            ));
        }
        n -= got as u64;
    }
    Ok(())
}

impl<R: Read> Read for MultiFrameReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.done {
                return Ok(0);
            }
            if self.dec.is_none() {
                let mut d = FrameDecoder::new();
                match d.init(&mut self.src) {
                    Ok(()) => self.dec = Some(d),
                    Err(FrameDecoderError::ReadFrameHeaderError(
                        ReadFrameHeaderError::SkipFrame { length, .. },
                    )) => {
                        skip_bytes(&mut self.src, length as u64)?;
                        continue;
                    }
                    Err(_) => {
                        // clean end of stream (or a frame we cannot decode)
                        self.done = true;
                        return Ok(0);
                    }
                }
            }
            let d = self.dec.as_mut().unwrap();
            if d.is_finished() && d.can_collect() == 0 {
                self.dec = None; // move on to the next frame, if any
                continue;
            }
            while d.can_collect() == 0 && !d.is_finished() {
                if d.decode_blocks(&mut self.src, BlockDecodingStrategy::UptoBlocks(1))
                    .is_err()
                {
                    self.done = true;
                    return Ok(0);
                }
            }
            let n = d.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
        }
    }
}

#[derive(Deserialize, Default)]
struct RolloutLine {
    #[serde(rename = "type")]
    ty: Option<String>,
    timestamp: Option<String>,
    payload: Option<Payload>,
}

/// The union of every payload field we use. Unknown fields (including the
/// huge `output` / `world_state` blobs) are skipped by serde.
#[derive(Deserialize, Default)]
struct Payload {
    #[serde(rename = "type")]
    ty: Option<String>,
    role: Option<String>,
    name: Option<String>,
    arguments: Option<String>,
    input: Option<String>,
    content: Option<Value>,
    id: Option<String>,
    session_id: Option<String>,
    cwd: Option<String>,
    runtime_workspace_roots: Option<Vec<String>>,
    model: Option<String>,
    git: Option<Value>,
}

/// Extract the 36-char UUID at the end of a `rollout-…-<uuid>` file name.
fn uuid_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let stem = stem.strip_suffix(".jsonl").unwrap_or(stem);
    if stem.len() < 36 {
        return None;
    }
    let cand = &stem[stem.len() - 36..];
    let ok = cand.chars().filter(|c| *c == '-').count() == 4
        && cand.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if ok {
        Some(cand.to_string())
    } else {
        None
    }
}

fn content_texts(content: &Value) -> Vec<String> {
    match content {
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str).map(str::to_string))
            .collect(),
        Value::String(s) => vec![s.clone()],
        _ => vec![],
    }
}

/// Text the Codex harness injects as a `user` message. None of it is a human prompt.
fn is_harness_context(text: &str) -> bool {
    let t = text.trim_start();
    const PREFIXES: &[&str] = &[
        "<environment_context",
        "<external_browser_tabs",
        "<guardian_context_omission",
        "<app-context",
        "<user_instructions",
        "<permissions",
        "<collaboration_mode",
        "<turn_aborted",
        "<image",
        "</image",
        "<in-app-browser-context",
        "<user_shell_command",
        ">>> ",
        "The following is the Codex agent history",
        "The active permission profile",
        "The Codex agent has requested",
        "Planned action JSON:",
        "Assess the exact planned action",
        "Reviewed Codex session id:",
        "Host notice:",
    ];
    if PREFIXES.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    // planned-action JSON blocks: {"command": [...], "workdir": ...}
    t.starts_with('{') && t.contains("\"command\"") && t.contains("\"workdir\"")
}

/// Codex Desktop prepends an attachment list to a real request:
/// `# Files mentioned by the user:\n…\n## My request:\n<the actual request>`.
/// Keep only the real request.
fn strip_attachment_wrapper(text: &str) -> String {
    if text
        .trim_start()
        .starts_with("# Files mentioned by the user:")
    {
        if let Some(idx) = text.find("## My request:") {
            return text[idx + "## My request:".len()..].trim().to_string();
        }
    }
    text.to_string()
}

/// Summarise a Codex `function_call` for the `tool` role.
fn function_call_text(name: &str, arguments: &str) -> String {
    let detail = match serde_json::from_str::<Value>(arguments) {
        Ok(v) => v
            .get("cmd")
            .or_else(|| v.get("command"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| arguments.to_string()),
        Err(_) => arguments.to_string(),
    };
    let detail = truncate_chars(&normalize_ws(&detail), 240);
    if detail.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {detail}")
    }
}

/// Summarise a Codex `custom_tool_call` (e.g. `apply_patch`) for the `tool` role.
fn custom_call_text(name: &str, input: &str) -> String {
    let mut files: Vec<String> = Vec::new();
    for line in input.lines() {
        for prefix in ["*** Add File: ", "*** Update File: ", "*** Delete File: "] {
            if let Some(f) = line.strip_prefix(prefix) {
                let f = f.trim();
                if !f.is_empty() && !files.iter().any(|x| x == f) {
                    files.push(f.to_string());
                }
            }
        }
    }
    let detail = if !files.is_empty() {
        truncate_chars(&files.join(", "), 240)
    } else {
        truncate_chars(&normalize_ws(input), 160)
    };
    if detail.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {detail}")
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

/// Parse one Codex rollout file (plain or zstd-compressed).
pub fn parse_codex(path: &Path) -> Result<Option<ParsedFile>> {
    let compressed = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("zst"))
        .unwrap_or(false);
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut reader: Box<dyn BufRead> = if compressed {
        Box::new(BufReader::with_capacity(
            256 * 1024,
            MultiFrameReader::new(BufReader::new(file)),
        ))
    } else {
        Box::new(BufReader::with_capacity(256 * 1024, file))
    };

    let src_path = path.to_string_lossy().into_owned();
    let mut raw: Vec<u8> = Vec::new();
    let mut session_id = String::new();
    let mut cwd = String::new();
    let mut branch: Option<String> = None;
    let mut models: Vec<String> = Vec::new();
    let mut first_user: Option<String> = None;
    let mut started: Option<(i64, String)> = None;
    let mut ended: Option<(i64, String)> = None;
    let mut messages: Vec<Message> = Vec::new();
    let mut idx = 0u32;

    loop {
        raw.clear();
        let n = reader.read_until(b'\n', &mut raw)?;
        if n == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&raw);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<RolloutLine>(line) else {
            continue;
        };
        let ty = v.ty.as_deref().unwrap_or("");
        let ts = v.timestamp.as_deref().unwrap_or("");
        let payload = v.payload.unwrap_or_default();

        match ty {
            "session_meta" => {
                if session_id.is_empty() {
                    if let Some(s) = payload.session_id.as_deref().or(payload.id.as_deref()) {
                        session_id = s.to_string();
                    }
                }
                if cwd.is_empty() {
                    if let Some(c) = payload.cwd.as_deref() {
                        cwd = c.to_string();
                    } else if let Some(c) = payload
                        .runtime_workspace_roots
                        .as_ref()
                        .and_then(|a| a.first())
                    {
                        cwd = c.clone();
                    }
                }
                if branch.is_none() {
                    if let Some(git) = &payload.git {
                        if let Some(b) = git
                            .get("branch")
                            .and_then(Value::as_str)
                            .or_else(|| git.get("ref").and_then(Value::as_str))
                        {
                            branch = Some(b.to_string());
                        }
                    }
                }
            }
            "turn_context" => {
                if let Some(m) = payload.model.as_deref() {
                    if !models.iter().any(|x| x == m) {
                        models.push(m.to_string());
                    }
                }
                if cwd.is_empty() {
                    if let Some(c) = payload.cwd.as_deref() {
                        cwd = c.to_string();
                    }
                }
            }
            "response_item" => match payload.ty.as_deref().unwrap_or("") {
                "message" => {
                    let role = payload.role.as_deref().unwrap_or("");
                    let joined =
                        content_texts(payload.content.as_ref().unwrap_or(&Value::Null)).join("\n");
                    let text = strip_attachment_wrapper(joined.trim());
                    let text = text.trim();
                    if text.is_empty() {
                        continue;
                    }
                    let mapped = match role {
                        "user" => {
                            if is_harness_context(text) {
                                continue;
                            }
                            Some("user")
                        }
                        "assistant" => Some("assistant"),
                        _ => None, // developer / system context is not searchable
                    };
                    let Some(role) = mapped else {
                        continue;
                    };
                    if role == "user" && first_user.is_none() {
                        first_user = Some(text.to_string());
                    }
                    messages.push(Message {
                        session_key: String::new(),
                        source: src_path.clone(),
                        idx,
                        role: role.to_string(),
                        ts: ts.to_string(),
                        text: text.to_string(),
                        toks: 0,
                    });
                    idx += 1;
                    track_time(&mut started, &mut ended, ts);
                }
                "function_call" => {
                    let name = payload.name.as_deref().unwrap_or("tool").to_string();
                    let args = payload.arguments.as_deref().unwrap_or("");
                    messages.push(Message {
                        session_key: String::new(),
                        source: src_path.clone(),
                        idx,
                        role: "tool".into(),
                        ts: ts.to_string(),
                        text: function_call_text(&name, args),
                        toks: 0,
                    });
                    idx += 1;
                    track_time(&mut started, &mut ended, ts);
                }
                "custom_tool_call" => {
                    let name = payload.name.as_deref().unwrap_or("tool").to_string();
                    let input = payload.input.as_deref().unwrap_or("");
                    messages.push(Message {
                        session_key: String::new(),
                        source: src_path.clone(),
                        idx,
                        role: "tool".into(),
                        ts: ts.to_string(),
                        text: custom_call_text(&name, input),
                        toks: 0,
                    });
                    idx += 1;
                    track_time(&mut started, &mut ended, ts);
                }
                _ => {}
            },
            _ => {}
        }
    }

    if session_id.is_empty() {
        session_id = uuid_from_filename(path).unwrap_or_else(|| {
            path.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    }
    if session_id.is_empty() && messages.is_empty() {
        return Ok(None);
    }

    let key = format!("codex:{session_id}");
    for m in &mut messages {
        m.session_key = key.clone();
    }
    let n_prompts = messages.iter().filter(|m| m.role == "user").count() as u32;
    let n_messages = messages.len() as u32;
    let title = first_user
        .as_deref()
        .map(|p| truncate_chars(&normalize_ws(p), 80));

    let session = SessionMeta {
        key,
        id: session_id,
        agent: "codex".into(),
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
        tokens_in: 0,
        tokens_out: 0,
        first_user_prompt: first_user
            .map(|p| truncate_chars(&normalize_ws(&p), 400))
            .unwrap_or_default(),
        resumable: true,
    };

    Ok(Some(ParsedFile {
        session: Some(session),
        messages,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_lines() -> Vec<String> {
        [
            json!({"timestamp":"2026-12-18T08:53:50Z","type":"session_meta","payload":{"id":"01a2885b-83f0-74f1-8c18-d1e591fa643a","session_id":"01a2885b-83f0-74f1-8c18-d1e591fa643a","cwd":"C:\\codex projects","git":{"branch":"main"}}}),
            json!({"timestamp":"2026-12-18T08:53:50Z","type":"turn_context","payload":{"model":"gpt-5.2-codex","cwd":"C:\\codex projects"}}),
            json!({"timestamp":"2026-12-18T08:53:50Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"<app-context>developer stuff</app-context>"}]}}),
            json!({"timestamp":"2026-12-18T08:53:50Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>C:\\codex projects</cwd>\n</environment_context>"}]}}),
            json!({"timestamp":"2026-12-18T08:53:50Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"The following is the Codex agent history added since your last approval. do not index me"}]}}),
            json!({"timestamp":"2026-12-18T08:53:50Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<external_browser_tabs>ambient ui state</external_browser_tabs>"}]}}),
            json!({"timestamp":"2026-12-18T08:53:51Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Refactor the merge script and explain why"}]}}),
            json!({"timestamp":"2026-12-18T08:53:52Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<image name=[Image #1] path=\"C:\\tmp\\a.png\">"}]}}),
            json!({"timestamp":"2026-12-18T08:53:53Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# Files mentioned by the user:\n\n## report.docx: C:/x/report.docx\n\n## My request:\nAttached: revise the intro paragraph."}]}}),
            json!({"timestamp":"2026-12-18T08:53:54Z","type":"response_item","payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"hidden chain of thought"}]}}),
            json!({"timestamp":"2026-12-18T08:53:55Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"I will start by reading the merge script."}]}}),
            json!({"timestamp":"2026-12-18T08:53:56Z","type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"Get-Content merge.py\"}"}}),
            json!({"timestamp":"2026-12-18T08:53:57Z","type":"response_item","payload":{"type":"function_call_output","output":"huge output that must not be indexed"}}),
            json!({"timestamp":"2026-12-18T08:54:00Z","type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: merge.py\n@@\n*** End Patch\n"}}),
            json!({"timestamp":"2026-12-18T08:54:01Z","type":"response_item","payload":{"type":"custom_tool_call_output","output":"ok"}}),
            json!({"timestamp":"2026-12-18T08:54:00Z","type":"event_msg","payload":{"type":"user_message","message":"duplicate of the user message"}}),
            json!({"timestamp":"2026-12-18T08:54:00Z","type":"world_state","payload":{"huge":true}}),
            json!({"timestamp":"2026-12-18T08:54:02Z","type":"token_usage_record","payload":{"x":1}}),
        ]
        .iter()
        .map(|v| v.to_string())
        .collect()
    }

    fn write_lines(
        dir: &crate::testutil::TempDir,
        name: &str,
        lines: &[String],
    ) -> std::path::PathBuf {
        let p = dir.path().join(name);
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    #[test]
    fn parses_plain_rollout() {
        let dir = crate::testutil::TempDir::new();
        let p = write_lines(
            &dir,
            "rollout-2026-12-18T16-53-48-01a2885b-83f0-74f1-8c18-d1e591fa643a.jsonl",
            &sample_lines(),
        );
        let parsed = parse_codex(&p).unwrap().unwrap();
        let s = parsed.session.unwrap();
        assert_eq!(s.key, "codex:01a2885b-83f0-74f1-8c18-d1e591fa643a");
        assert_eq!(s.id, "01a2885b-83f0-74f1-8c18-d1e591fa643a");
        assert_eq!(s.agent, "codex");
        assert_eq!(s.project, "C:\\codex projects");
        assert_eq!(s.project_name, "codex projects");
        assert_eq!(s.models, vec!["gpt-5.2-codex"]);
        assert_eq!(s.git_branch.as_deref(), Some("main"));
        assert_eq!(
            s.title.as_deref(),
            Some("Refactor the merge script and explain why")
        );
        assert_eq!(s.started_at, "2026-12-18T08:53:51Z");
        assert_eq!(s.ended_at, "2026-12-18T08:54:00Z");
        assert!(s.resumable);

        let roles: Vec<&str> = parsed.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, vec!["user", "user", "assistant", "tool", "tool"]);
        assert_eq!(
            parsed.messages[0].text,
            "Refactor the merge script and explain why"
        );
        assert_eq!(
            parsed.messages[1].text,
            "Attached: revise the intro paragraph."
        );
        assert_eq!(
            parsed.messages[3].text,
            "exec_command: Get-Content merge.py"
        );
        assert_eq!(parsed.messages[4].text, "apply_patch: merge.py");
        let all: String = parsed.messages.iter().map(|m| m.text.clone()).collect();
        assert!(!all.contains("hidden chain of thought"));
        assert!(!all.contains("huge output"));
        assert!(!all.contains("developer stuff"));
        assert!(!all.contains("environment_context"));
        assert!(!all.contains("duplicate"));
        assert!(!all.contains("do not index me"));
        assert!(!all.contains("ambient ui state"));
        assert!(!all.contains("Image #1"));
        assert!(!all.contains("Files mentioned by the user"));
        assert!(all.contains("Attached: revise the intro paragraph."));
    }

    fn zst(bytes: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
    }

    #[test]
    fn parses_zstd_compressed_rollout_single_and_multi_frame() {
        let dir = crate::testutil::TempDir::new();
        let lines = sample_lines();
        let whole = (lines.join("\n") + "\n").into_bytes();

        // single frame; the session id comes from session_meta
        let p1 = dir
            .path()
            .join("rollout-2026-06-21T01-03-31-019ee5fc-d046-77d1-a26e-38e8b3a20244.jsonl.zst");
        std::fs::write(&p1, zst(&whole)).unwrap();
        let parsed = parse_codex(&p1).unwrap().unwrap();
        let s = parsed.session.unwrap();
        assert_eq!(s.id, "01a2885b-83f0-74f1-8c18-d1e591fa643a");
        assert_eq!(parsed.messages.len(), 5);

        // a rollout without session_meta falls back to the UUID in the file name
        let no_meta: Vec<String> = lines
            .iter()
            .filter(|l| !l.contains("\"session_meta\""))
            .cloned()
            .collect();
        let p2 = dir
            .path()
            .join("rollout-2026-06-22T01-03-31-019ee5fc-d046-77d1-a26e-38e8b3a20244.jsonl.zst");
        std::fs::write(&p2, zst((no_meta.join("\n") + "\n").as_bytes())).unwrap();
        let parsed2 = parse_codex(&p2).unwrap().unwrap();
        assert_eq!(
            parsed2.session.unwrap().id,
            "019ee5fc-d046-77d1-a26e-38e8b3a20244"
        );
        assert_eq!(parsed2.messages.len(), 5);

        // two concatenated frames, splitting a line in the middle of the JSON
        let mid = whole.len() / 2;
        let mut multi = zst(&whole[..mid]);
        multi.extend_from_slice(&zst(&whole[mid..]));
        let p3 = dir
            .path()
            .join("rollout-2026-06-23T01-03-31-019ee5fc-d046-77d1-a26e-38e8b3a20244.jsonl.zst");
        std::fs::write(&p3, multi).unwrap();
        let parsed3 = parse_codex(&p3).unwrap().unwrap();
        assert_eq!(parsed3.messages.len(), 5);
        assert_eq!(parsed3.messages[4].text, "apply_patch: merge.py");
    }

    #[test]
    fn helpers() {
        assert_eq!(
            uuid_from_filename(Path::new(
                "rollout-2026-12-18T16-53-48-01a2885b-83f0-74f1-8c18-d1e591fa643a.jsonl"
            )),
            Some("01a2885b-83f0-74f1-8c18-d1e591fa643a".to_string())
        );
        assert_eq!(uuid_from_filename(Path::new("random.jsonl")), None);
        assert_eq!(
            custom_call_text(
                "apply_patch",
                "*** Begin Patch\n*** Add File: a.rs\n*** Add File: b.rs\n*** End Patch"
            ),
            "apply_patch: a.rs, b.rs"
        );
        assert_eq!(
            function_call_text("exec_command", r#"{"cmd":"ls -la"}"#),
            "exec_command: ls -la"
        );
        assert!(is_harness_context("  <environment_context>\n<cwd>x</cwd>"));
        assert!(!is_harness_context("Refactor the merge script"));
    }
}
