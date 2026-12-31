//! Higher-level commands: show, list, stats, resume, open.

use crate::index::Paths;
use crate::model::{Index, Message, SessionMeta};
use crate::util::{
    fmt_time, fmt_ts, human_bytes, human_compact, human_int, normalize_ws, pad_right, short_id,
    tilde_path, truncate_chars, ts_millis, Style,
};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolve a session by exact key, id prefix or key prefix.
pub fn resolve_session<'a>(index: &'a Index, target: &str) -> Result<&'a SessionMeta> {
    let t = target.trim();
    if t.is_empty() {
        bail!("empty session id");
    }
    if let Some(s) = index.sessions.get(t) {
        return Ok(s);
    }
    let mut cands: Vec<&SessionMeta> = index
        .sessions
        .values()
        .filter(|s| s.id.starts_with(t) || s.key.starts_with(t))
        .collect();
    if cands.is_empty() {
        let needle = format!(":{t}");
        cands = index
            .sessions
            .values()
            .filter(|s| s.key.contains(&needle))
            .collect();
    }
    cands.sort_by_key(|s| std::cmp::Reverse(ts_millis(&s.ended_at)));
    match cands.len() {
        0 => bail!("no session matches `{target}` (try `lore list`)"),
        1 => Ok(cands[0]),
        _ => {
            // Several files can share one session id (main + subagents). Prefer
            // the resumable main session when all matches are the same session.
            let same_id = cands.iter().all(|s| s.id == cands[0].id);
            if same_id {
                if let Some(main) = cands.iter().copied().find(|s| s.resumable) {
                    return Ok(main);
                }
            }
            let main_only: Vec<&SessionMeta> =
                cands.iter().copied().filter(|s| s.resumable).collect();
            let pool = if main_only.len() == 1 {
                main_only
            } else {
                cands
            };
            if pool.len() == 1 {
                return Ok(pool[0]);
            }
            let mut msg = format!("`{target}` is ambiguous — {} sessions match:", pool.len());
            for s in pool.iter().take(8) {
                msg.push_str(&format!(
                    "\n  {}  {}  {}  {}",
                    s.key,
                    fmt_ts(&s.ended_at),
                    s.project_name,
                    s.title.as_deref().unwrap_or("")
                ));
            }
            bail!(msg)
        }
    }
}

/// Short display id used in lists (subagents also show their agent id).
pub fn display_id(s: &SessionMeta) -> String {
    if s.agent == "claude-subagent" {
        let sub = s.key.rsplit('#').next().unwrap_or("");
        format!("{}/{}", short_id(&s.id), short_id(sub))
    } else {
        short_id(&s.id)
    }
}

/// The shell command that reopens a session, if we know how.
pub fn resume_command(s: &SessionMeta) -> String {
    match s.agent.as_str() {
        "codex" => format!("codex resume {}", s.id),
        "claude-subagent" => format!(
            "# subagent of {} — resume with: claude --resume {}",
            s.id, s.id
        ),
        _ => format!("claude --resume {}", s.id),
    }
}

fn role_painted(role: &str, width: usize, style: &Style) -> String {
    let padded = pad_right(role, width);
    match role {
        "user" => style.magenta(&padded),
        "assistant" => style.cyan(&padded),
        _ => style.dim(&padded),
    }
}

// ---------------------------------------------------------------------------
// show
// ---------------------------------------------------------------------------

pub fn cmd_show(
    index: &Index,
    target: &str,
    n: usize,
    full: bool,
    prompts_only: bool,
    json: bool,
    style: &Style,
) -> Result<i32> {
    let s = resolve_session(index, target)?;
    let mut msgs: Vec<&Message> = index
        .messages
        .iter()
        .filter(|m| m.session_key == s.key)
        .collect();
    msgs.sort_by(|a, b| {
        ts_millis(&a.ts)
            .cmp(&ts_millis(&b.ts))
            .then(a.idx.cmp(&b.idx))
    });

    if json {
        let v = serde_json::json!({ "session": s, "messages": msgs });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }

    let mut out = String::new();
    let label = |l: &str| style.dim(&pad_right(l, 9));
    out.push_str(&format!("{} {}\n", style.bold("Session"), s.key));
    if let Some(t) = &s.title {
        out.push_str(&format!("  {}\"{}\"\n", label("title"), t));
    }
    if !s.project.is_empty() {
        let mut proj = s.project.clone();
        if let Some(b) = &s.git_branch {
            if !b.is_empty() {
                proj.push_str(&format!("  ({b})"));
            }
        }
        out.push_str(&format!("  {}{}\n", label("project"), proj));
    }
    out.push_str(&format!(
        "  {}{} → {}\n",
        label("window"),
        fmt_ts(&s.started_at),
        fmt_ts(&s.ended_at)
    ));
    out.push_str(&format!("  {}{}\n", label("model"), s.model_list()));
    let mut stats = format!("{} messages · {} prompts", s.n_messages, s.n_prompts);
    if s.tokens_in > 0 || s.tokens_out > 0 {
        stats.push_str(&format!(
            " · {} tokens in / {} out",
            human_compact(s.tokens_in),
            human_compact(s.tokens_out)
        ));
    }
    out.push_str(&format!("  {}{}\n", label("stats"), stats));
    out.push_str(&format!(
        "  {}{}\n",
        label("file"),
        tilde_path(Path::new(&s.file))
    ));
    if s.resumable {
        out.push_str(&format!(
            "  {}{}  {}\n",
            label("resume"),
            style.cyan(&resume_command(s)),
            style.dim(&format!("(in {})", s.project))
        ));
    }

    let selected: Vec<&Message> = if prompts_only {
        msgs.iter().filter(|m| m.role == "user").copied().collect()
    } else {
        msgs.iter().take(n.max(1)).copied().collect()
    };
    out.push('\n');
    let header = if prompts_only {
        format!("timeline · user prompts ({})", selected.len())
    } else if full || selected.len() == msgs.len() {
        format!("timeline · all {} messages", msgs.len())
    } else {
        format!(
            "timeline · first {} of {} messages  (-n N for more, --prompts for prompts only)",
            selected.len(),
            msgs.len()
        )
    };
    out.push_str(&format!("  {}\n", style.dim(&header)));
    for m in &selected {
        let t = fmt_time(&m.ts);
        if full {
            out.push_str(&format!(
                "  {}  {}\n",
                style.dim(&t),
                role_painted(&m.role, 0, style)
            ));
            for line in m.text.lines() {
                out.push_str(&format!("      {line}\n"));
            }
            out.push('\n');
        } else {
            let text = truncate_chars(&normalize_ws(&m.text), 120);
            out.push_str(&format!(
                "  {}  {}  {}\n",
                style.dim(&t),
                role_painted(&m.role, 9, style),
                text
            ));
        }
    }
    if s.resumable {
        out.push_str(&format!(
            "\n  {}\n",
            style.dim(&format!(
                "lore resume {}   ·   lore show {} --json",
                short_id(&s.id),
                short_id(&s.id)
            ))
        ));
    }
    print!("{out}");
    Ok(0)
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

pub struct ListOpts {
    pub limit: usize,
    pub project: Option<String>,
    pub agent: Option<String>,
    pub json: bool,
}

fn agent_matches(agent: &str, filter: &str) -> bool {
    let a = filter.to_lowercase();
    match a.as_str() {
        "all" => true,
        "claude" | "claude-code" => agent == "claude-code",
        "subagent" | "claude-subagent" => agent == "claude-subagent",
        "codex" => agent == "codex",
        other => agent == other,
    }
}

pub fn cmd_list(index: &Index, opts: &ListOpts, style: &Style) -> Result<i32> {
    let mut sessions: Vec<&SessionMeta> = index
        .sessions
        .values()
        .filter(|s| {
            if let Some(p) = &opts.project {
                let p = p.to_lowercase();
                if !s.project.to_lowercase().contains(&p)
                    && !s.project_name.to_lowercase().contains(&p)
                {
                    return false;
                }
            }
            if let Some(a) = &opts.agent {
                if !agent_matches(&s.agent, a) {
                    return false;
                }
            }
            true
        })
        .collect();
    sessions.sort_by(|a, b| {
        ts_millis(&b.ended_at)
            .cmp(&ts_millis(&a.ended_at))
            .then_with(|| a.key.cmp(&b.key))
    });
    sessions.truncate(opts.limit.max(1));

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&sessions)?);
        return Ok(0);
    }
    if sessions.is_empty() {
        println!(
            "{}",
            style.dim("No sessions indexed yet. Use Claude Code or Codex, then run `lore index`.")
        );
        return Ok(0);
    }

    let rows: Vec<(String, String, String, String, String, String)> = sessions
        .iter()
        .map(|s| {
            (
                display_id(s),
                fmt_ts(&s.ended_at),
                s.n_messages.to_string(),
                s.agent.clone(),
                s.project_name.clone(),
                truncate_chars(
                    &normalize_ws(s.title.as_deref().unwrap_or(
                        if s.first_user_prompt.is_empty() {
                            "—"
                        } else {
                            &s.first_user_prompt
                        },
                    )),
                    60,
                ),
            )
        })
        .collect();
    let w_id = rows
        .iter()
        .map(|r| r.0.chars().count())
        .max()
        .unwrap_or(8)
        .max(8);
    let w_date = 16;
    let w_msg = rows.iter().map(|r| r.2.len()).max().unwrap_or(3).max(3);
    let w_agent = rows
        .iter()
        .map(|r| r.3.chars().count())
        .max()
        .unwrap_or(10)
        .max(10);
    let w_proj = rows
        .iter()
        .map(|r| r.4.chars().count())
        .max()
        .unwrap_or(7)
        .clamp(7, 22);

    let mut out = String::new();
    out.push_str(&format!(
        "{} {}\n",
        style.bold("RECENT SESSIONS"),
        style.dim(&format!("({})", sessions.len()))
    ));
    out.push_str(&format!(
        "  {}  {}  {}  {}  {}  {}\n",
        style.dim(&pad_right("SESSION", w_id)),
        style.dim(&pad_right("ENDED", w_date)),
        style.dim(&format!("{:>w$}", "MSG", w = w_msg)),
        style.dim(&pad_right("AGENT", w_agent)),
        style.dim(&pad_right("PROJECT", w_proj)),
        style.dim("TITLE")
    ));
    for r in &rows {
        let msg = format!("{:>w$}", r.2, w = w_msg);
        out.push_str(&format!(
            "  {}  {}  {}  {}  {}  {}\n",
            style.bold_cyan(&pad_right(&r.0, w_id)),
            style.dim(&pad_right(&r.1, w_date)),
            msg,
            pad_right(&r.3, w_agent),
            style.green(&pad_right(&truncate_chars(&r.4, w_proj), w_proj)),
            r.5
        ));
    }
    out.push_str(&format!(
        "\n  {}\n",
        style.dim("lore show <id>   ·   lore resume <id>   ·   lore search \"…\"")
    ));
    print!("{out}");
    Ok(0)
}

// ---------------------------------------------------------------------------
// stats
// ---------------------------------------------------------------------------

pub fn cmd_stats(paths: &Paths, index: &Index, json: bool, style: &Style) -> Result<i32> {
    let mut by_agent: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_role: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_project: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_model: BTreeMap<String, usize> = BTreeMap::new();
    let mut min_ts = String::new();
    let mut max_ts = String::new();
    for s in index.sessions.values() {
        *by_agent.entry(s.agent.clone()).or_default() += 1;
        *by_project.entry(s.project_name.clone()).or_default() += 1;
        for m in &s.models {
            *by_model.entry(m.clone()).or_default() += 1;
        }
        if !s.started_at.is_empty()
            && (min_ts.is_empty() || ts_millis(&s.started_at) < ts_millis(&min_ts))
        {
            min_ts = s.started_at.clone();
        }
        if ts_millis(&s.ended_at) > ts_millis(&max_ts) {
            max_ts = s.ended_at.clone();
        }
    }
    for m in &index.messages {
        *by_role.entry(m.role.clone()).or_default() += 1;
    }
    let text_bytes: usize = index.messages.iter().map(|m| m.text.len()).sum();
    let index_bytes = std::fs::metadata(&paths.index_file)
        .map(|m| m.len())
        .unwrap_or(0);

    let top = |map: &BTreeMap<String, usize>, n: usize| -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> = map.iter().map(|(k, v)| (k.clone(), *v)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(n);
        v
    };
    let agents: Vec<serde_json::Value> = by_agent
        .iter()
        .map(|(k, v)| serde_json::json!({"agent": k, "sessions": v}))
        .collect();
    let roles: Vec<serde_json::Value> = by_role
        .iter()
        .map(|(k, v)| serde_json::json!({"role": k, "messages": v}))
        .collect();

    if json {
        let v = serde_json::json!({
            "index_file": paths.index_file,
            "index_bytes": index_bytes,
            "built_at": index.built_at,
            "sessions": index.sessions.len(),
            "messages": index.messages.len(),
            "text_bytes": text_bytes,
            "vocabulary": index.postings.len(),
            "first_ts": min_ts,
            "last_ts": max_ts,
            "agents": agents,
            "roles": roles,
            "top_projects": top(&by_project, 10),
            "top_models": top(&by_model, 10),
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }

    let mut out = String::new();
    out.push_str(&format!("{}\n\n", style.bold("lore stats")));
    let label = |l: &str| style.dim(&pad_right(l, 11));
    out.push_str(&format!(
        "  {}{}  {}\n",
        label("index"),
        tilde_path(&paths.index_file),
        style.dim(&format!(
            "({} on disk, built {})",
            human_bytes(index_bytes),
            fmt_ts(&index.built_at)
        ))
    ));
    let agent_summary: Vec<String> = by_agent.iter().map(|(k, v)| format!("{k} {v}")).collect();
    out.push_str(&format!(
        "  {}{} sessions  {}\n",
        label("sessions"),
        human_int(index.sessions.len() as u64),
        style.dim(&format!("({})", agent_summary.join(" · ")))
    ));
    let role_summary: Vec<String> = by_role
        .iter()
        .map(|(k, v)| format!("{k} {}", human_int(*v as u64)))
        .collect();
    out.push_str(&format!(
        "  {}{} messages  {}\n",
        label("messages"),
        human_int(index.messages.len() as u64),
        style.dim(&format!("({})", role_summary.join(" · ")))
    ));
    out.push_str(&format!(
        "  {}{} of text · {} unique terms · avg {:.0} tokens/message\n",
        label("corpus"),
        human_bytes(text_bytes as u64),
        human_int(index.postings.len() as u64),
        index.avg_len
    ));
    if !min_ts.is_empty() {
        out.push_str(&format!(
            "  {}{} → {}\n",
            label("span"),
            fmt_ts(&min_ts),
            fmt_ts(&max_ts)
        ));
    }

    let tp = top(&by_project, 8);
    if !tp.is_empty() {
        out.push_str(&format!("\n  {}\n", style.dim("top projects")));
        let w = tp
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(8)
            .max(8);
        for (name, count) in tp {
            out.push_str(&format!(
                "    {}  {:>4} sessions\n",
                pad_right(&name, w),
                count
            ));
        }
    }
    let tm = top(&by_model, 6);
    if !tm.is_empty() {
        out.push_str(&format!("\n  {}\n", style.dim("top models")));
        let w = tm
            .iter()
            .map(|(k, _)| k.chars().count())
            .max()
            .unwrap_or(8)
            .max(8);
        for (name, count) in tm {
            out.push_str(&format!("    {}  {:>4}\n", pad_right(&name, w), count));
        }
    }
    print!("{out}");
    Ok(0)
}

// ---------------------------------------------------------------------------
// open
// ---------------------------------------------------------------------------

pub fn cmd_open(index: &Index, target: &str) -> Result<i32> {
    let s = resolve_session(index, target)?;
    println!("{}", s.file);
    Ok(0)
}

// ---------------------------------------------------------------------------
// resume
// ---------------------------------------------------------------------------

/// Find `name` on PATH. On Windows honours PATHEXT (so npm `.cmd` shims are
/// found); on Unix requires the executable bit.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    #[cfg(windows)]
    {
        let exts: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();
        for dir in std::env::split_paths(&path) {
            if name.contains('/') || name.contains('\\') {
                let direct = dir.join(name);
                if direct.is_file() {
                    return Some(direct);
                }
                continue;
            }
            for ext in &exts {
                let cand = dir.join(format!("{name}{ext}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in std::env::split_paths(&path) {
            let cand = dir.join(name);
            if let Ok(md) = std::fs::metadata(&cand) {
                if md.is_file() && md.permissions().mode() & 0o111 != 0 {
                    return Some(cand);
                }
            }
        }
        None
    }
}

fn spawn_agent(exe: &Path, program: &str, args: &[String], cwd: &Path) -> Result<i32> {
    let mut cmd = {
        #[cfg(windows)]
        {
            let ext = exe
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "cmd" || ext == "bat" {
                let mut c = Command::new("cmd");
                c.arg("/C").arg(exe);
                c
            } else {
                Command::new(exe)
            }
        }
        #[cfg(not(windows))]
        {
            Command::new(exe)
        }
    };
    cmd.args(args).current_dir(cwd);
    let status = cmd
        .status()
        .with_context(|| format!("failed to start `{program}`"))?;
    Ok(status.code().unwrap_or(1))
}

pub fn cmd_resume(index: &Index, target: &str, print_only: bool, _style: &Style) -> Result<i32> {
    let s = resolve_session(index, target)?;
    if !s.resumable {
        bail!(
            "`{}` is a subagent transcript and cannot be resumed directly — resume its parent instead:\n  lore resume {}",
            s.key,
            short_id(&s.id)
        );
    }
    let (program, args): (&str, Vec<String>) = match s.agent.as_str() {
        "codex" => ("codex", vec!["resume".into(), s.id.clone()]),
        _ => ("claude", vec!["--resume".into(), s.id.clone()]),
    };
    let recorded = if s.project.is_empty() {
        None
    } else {
        Some(PathBuf::from(&s.project))
    };
    let print_cwd = recorded
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let display_cmd = format!(
        "cd \"{}\" && {} {}",
        print_cwd.display(),
        program,
        args.join(" ")
    );
    if print_only {
        println!("{display_cmd}");
        return Ok(0);
    }
    // Run in the session's project directory when it still exists.
    let cwd = match &recorded {
        Some(p) if p.is_dir() => p.clone(),
        _ => {
            if let Some(p) = &recorded {
                eprintln!(
                    "warning: project directory {} no longer exists — resuming in the current directory",
                    p.display()
                );
            }
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        }
    };
    let Some(exe) = find_program(program) else {
        eprintln!("error: `{program}` was not found on PATH — run it manually:");
        eprintln!("  {display_cmd}");
        return Ok(1);
    };
    spawn_agent(&exe, program, &args, &cwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionMeta;

    fn sess(key: &str, id: &str, agent: &str) -> SessionMeta {
        SessionMeta {
            key: key.into(),
            id: id.into(),
            agent: agent.into(),
            project: "/w/proj".into(),
            project_name: "proj".into(),
            title: Some("T".into()),
            started_at: "2026-12-01T10:00:00Z".into(),
            ended_at: "2026-12-01T10:00:00Z".into(),
            models: vec!["m".into()],
            git_branch: None,
            file: "f".into(),
            n_messages: 1,
            n_prompts: 1,
            tokens_in: 0,
            tokens_out: 0,
            first_user_prompt: "p".into(),
            resumable: true,
        }
    }

    #[test]
    fn resolves_sessions_by_prefix_and_prefers_main_over_subagent() {
        let mut index = Index::new();
        index.sessions.insert(
            "claude-code:abcdef01-0000".into(),
            sess("claude-code:abcdef01-0000", "abcdef01-0000", "claude-code"),
        );
        index
            .sessions
            .insert("claude-subagent:abcdef01-0000#agent1".into(), {
                let mut s = sess(
                    "claude-subagent:abcdef01-0000#agent1",
                    "abcdef01-0000",
                    "claude-subagent",
                );
                s.resumable = false;
                s
            });
        index.sessions.insert(
            "codex:12345678-0000".into(),
            sess("codex:12345678-0000", "12345678-0000", "codex"),
        );

        let s = resolve_session(&index, "abcdef01").unwrap();
        assert_eq!(s.key, "claude-code:abcdef01-0000");
        let s = resolve_session(&index, "codex:1234").unwrap();
        assert_eq!(s.key, "codex:12345678-0000");
        let s = resolve_session(&index, "12345678").unwrap();
        assert_eq!(s.agent, "codex");
        assert!(resolve_session(&index, "zzzz").is_err());
    }

    #[test]
    fn display_and_resume_commands() {
        let s = sess("claude-code:abcdef01-0000", "abcdef01-0000", "claude-code");
        assert_eq!(display_id(&s), "abcdef01");
        assert_eq!(resume_command(&s), "claude --resume abcdef01-0000");
        let c = sess("codex:12345678-0000", "12345678-0000", "codex");
        assert_eq!(resume_command(&c), "codex resume 12345678-0000");
        let sub = sess(
            "claude-subagent:abcdef01-0000#agent12345",
            "abcdef01-0000",
            "claude-subagent",
        );
        assert_eq!(display_id(&sub), "abcdef01/agent123");
    }

    #[test]
    fn agent_filter_matching() {
        assert!(agent_matches("claude-code", "claude"));
        assert!(agent_matches("claude-subagent", "subagent"));
        assert!(agent_matches("codex", "codex"));
        assert!(!agent_matches("codex", "claude"));
        assert!(agent_matches("codex", "all"));
    }
}
