//! Shared helpers for the end-to-end tests: a throw-away LORE_HOME with
//! synthetic Claude Code / Codex transcripts, plus wrappers for running the
//! real `lore` binary against it.
#![allow(dead_code)]

use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

pub const BIN: &str = env!("CARGO_BIN_EXE_lore");

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut p = std::env::temp_dir();
        p.push(format!(
            "lore-e2e-{}-{}-{}",
            std::process::id(),
            nanos,
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        TempDir { path: p }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub struct Sandbox {
    pub dir: TempDir,
    pub claude_dir: PathBuf,
    pub codex_dir: PathBuf,
    pub lore_home: PathBuf,
    pub home: PathBuf,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let dir = TempDir::new();
        let claude_dir = dir.path().join("claude").join("projects");
        let codex_dir = dir.path().join("codex").join("sessions");
        let lore_home = dir.path().join("lore-home");
        let home = dir.path().join("home");
        for d in [&claude_dir, &codex_dir, &home] {
            std::fs::create_dir_all(d).unwrap();
        }
        Sandbox {
            dir,
            claude_dir,
            codex_dir,
            lore_home,
            home,
        }
    }

    pub fn run_with_path(&self, args: &[&str], path_prefix: Option<&Path>) -> Output {
        let mut cmd = Command::new(BIN);
        cmd.args(args)
            .current_dir(self.dir.path())
            .env("LORE_HOME", &self.lore_home)
            .env("LORE_CLAUDE_DIR", &self.claude_dir)
            .env("LORE_CODEX_DIR", &self.codex_dir)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home);
        if let Some(prefix) = path_prefix {
            let old = std::env::var_os("PATH").unwrap_or_default();
            let mut parts = vec![prefix.to_path_buf()];
            parts.extend(std::env::split_paths(&old));
            cmd.env("PATH", std::env::join_paths(parts).unwrap());
        }
        cmd.output().expect("run lore")
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.run_with_path(args, None)
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "lore {:?} failed:\nstdout: {}\nstderr: {}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    pub fn json(&self, args: &[&str]) -> serde_json::Value {
        let s = self.ok(args);
        serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{s}"))
    }
}

/// Build a Claude Code transcript file with user prompts, assistant replies
/// and optional tool calls.
///
/// `turns`: (role, timestamp, text). role is `user`, `assistant` or `tool`
/// (`tool` becomes an assistant `tool_use` block).
pub fn write_claude_session(
    claude_dir: &Path,
    project: &str,
    session: &str,
    model: &str,
    turns: &[(&str, &str, &str)],
) -> PathBuf {
    let p = claude_dir.join(project).join(format!("{session}.jsonl"));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut lines: Vec<String> = Vec::new();
    let cwd = format!("/work/{project}");
    for (i, (role, ts, text)) in turns.iter().enumerate() {
        let v = match *role {
            "user" => json!({
                "type": "user", "sessionId": session, "cwd": cwd, "gitBranch": "main",
                "timestamp": ts,
                "message": {"role": "user", "content": text}
            }),
            "assistant" => json!({
                "type": "assistant", "sessionId": session, "cwd": cwd, "timestamp": ts,
                "message": {"model": model, "role": "assistant", "content": [{"type": "text", "text": text}],
                            "usage": {"input_tokens": 100, "output_tokens": 20}}
            }),
            "tool" => json!({
                "type": "assistant", "sessionId": session, "cwd": cwd, "timestamp": ts,
                "message": {"model": model, "role": "assistant", "content": [
                    {"type": "tool_use", "id": format!("toolu_{i}"), "name": "Bash", "input": {"command": text}}
                ]}
            }),
            other => panic!("unknown role {other}"),
        };
        lines.push(v.to_string());
    }
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    p
}

/// Build a Codex rollout file (plain JSONL).
/// `items`: (kind, timestamp, text, role) where kind is "message", "call" or "custom".
pub fn write_codex_rollout(
    codex_dir: &Path,
    file_name: &str,
    id: &str,
    cwd: &str,
    model: &str,
    items: &[(&str, &str, &str, &str)],
) -> PathBuf {
    let p = codex_dir.join("2026").join("12").join("31").join(file_name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut lines: Vec<String> = Vec::new();
    lines.push(
        json!({"timestamp":"2026-12-10T08:00:00Z","type":"session_meta","payload":{"id":id,"session_id":id,"cwd":cwd}})
            .to_string(),
    );
    lines.push(
        json!({"timestamp":"2026-12-10T08:00:01Z","type":"turn_context","payload":{"model":model,"cwd":cwd}})
            .to_string(),
    );
    for (kind, ts, text, role) in items {
        let v = match *kind {
            "message" => json!({
                "timestamp": ts, "type": "response_item",
                "payload": {"type": "message", "role": role, "content": [{"type": "input_text", "text": text}]}
            }),
            "call" => json!({
                "timestamp": ts, "type": "response_item",
                "payload": {"type": "function_call", "name": "exec_command", "arguments": json!({"cmd": text}).to_string()}
            }),
            "custom" => json!({
                "timestamp": ts, "type": "response_item",
                "payload": {"type": "custom_tool_call", "name": "apply_patch", "input": text}
            }),
            other => panic!("unknown kind {other}"),
        };
        lines.push(v.to_string());
    }
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    p
}

/// The standard fixture: 2 Claude sessions in different projects + 1 Codex session.
pub fn standard_fixture(sb: &Sandbox) {
    write_claude_session(
        &sb.claude_dir,
        "alpha",
        "11111111-1111-1111-1111-111111111111",
        "claude-opus-5-6",
        &[
            ("user", "2026-12-01T10:00:00Z", "为什么把 merge 逻辑关掉？"),
            (
                "assistant",
                "2026-12-01T10:00:05Z",
                "因为 public store 的 merge 校验一直失败。",
            ),
            ("tool", "2026-12-01T10:00:06Z", "git status --short"),
        ],
    );
    write_claude_session(
        &sb.claude_dir,
        "beta",
        "22222222-2222-2222-2222-222222222222",
        "claude-sonnet-5-6",
        &[
            (
                "user",
                "2026-12-05T09:00:00Z",
                "Add a cache layer for merge results",
            ),
            (
                "assistant",
                "2026-12-05T09:00:10Z",
                "Added an LRU cache in front of the merger.",
            ),
        ],
    );
    write_codex_rollout(
        &sb.codex_dir,
        "rollout-2026-12-10T08-00-00-01a2885b-83f0-74f1-8c18-d1e591fa643a.jsonl",
        "01a2885b-83f0-74f1-8c18-d1e591fa643a",
        "/work/gamma",
        "gpt-5.2-codex",
        &[
            (
                "message",
                "2026-12-10T08:00:02Z",
                "Explain the merge pipeline",
                "user",
            ),
            (
                "message",
                "2026-12-10T08:00:05Z",
                "The merge pipeline retries on transient errors.",
                "assistant",
            ),
            (
                "call",
                "2026-12-10T08:00:06Z",
                "pytest tests/test_merge.py",
                "",
            ),
        ],
    );
}
