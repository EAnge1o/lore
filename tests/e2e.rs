//! End-to-end tests: drive the real `lore` binary against synthetic Claude
//! Code and Codex transcripts in throw-away LORE_HOME / source directories.

mod common;

use common::*;
use serde_json::json;

#[test]
fn index_search_show_list_resume_flow() {
    let sb = Sandbox::new();
    standard_fixture(&sb);

    // ---- index -----------------------------------------------------------
    let idx = sb.json(&["index", "--json"]);
    assert_eq!(idx["added"], 3);
    assert_eq!(idx["sessions"], 3);
    assert_eq!(idx["messages"], 8); // 3 + 2 + 3
    assert!(idx["index_bytes"].as_u64().unwrap() > 0);
    assert!(std::path::Path::new(idx["index_file"].as_str().unwrap()).exists());

    // A second index run is a no-op.
    let idx2 = sb.json(&["index", "--json"]);
    assert_eq!(idx2["added"], 0);
    assert_eq!(idx2["updated"], 0);
    assert_eq!(idx2["unchanged"], 3);

    // ---- search: AND over words + CJK --------------------------------
    let r = sb.json(&["search", "merge", "校验", "--json"]);
    assert_eq!(r["total"], 1);
    let hit = &r["results"][0];
    assert_eq!(
        hit["session"],
        "claude-code:11111111-1111-1111-1111-111111111111"
    );
    assert_eq!(hit["agent"], "claude-code");
    assert_eq!(hit["project"], "/work/alpha");
    assert_eq!(hit["role"], "assistant");
    assert_eq!(hit["title"], "为什么把 merge 逻辑关掉？");
    assert!(hit["snippet"].as_str().unwrap().contains("merge"));
    assert!(hit["text"].as_str().unwrap().contains("校验"));

    // CJK substring
    let r = sb.json(&["search", "为什么", "--json"]);
    assert_eq!(r["total"], 1);
    assert_eq!(
        r["results"][0]["session"],
        "claude-code:11111111-1111-1111-1111-111111111111"
    );

    // exact substring: "mergex" must not match "merge", but "merge" finds "merged"
    let r = sb.json(&["search", "mergex", "--json"]);
    assert_eq!(r["total"], 0);
    let r = sb.json(&["search", "pipe", "--json"]);
    assert!(
        r["total"].as_u64().unwrap() >= 2,
        "substring 'pipe' should find 'pipeline'"
    );
    // one- and two-character terms work through the scan fallback
    let r = sb.json(&["search", "lr", "-n", "20", "--json"]);
    assert!(r["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["text"].as_str().unwrap().contains("LRU")));

    // ---- filters ---------------------------------------------------------
    let r = sb.json(&["search", "merge", "--agent", "codex", "--json"]);
    assert_eq!(r["total"], 3); // user + assistant + the test_merge.py tool call
    assert!(r["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| x["agent"] == "codex"
            && x["session"] == "codex:01a2885b-83f0-74f1-8c18-d1e591fa643a"));

    let r = sb.json(&[
        "search",
        "merge",
        "--role",
        "user",
        "--project",
        "alpha",
        "--json",
    ]);
    assert_eq!(r["total"], 1);
    assert_eq!(r["results"][0]["role"], "user");

    let r = sb.json(&["search", "merge", "--since", "2026-12-03", "--json"]);
    let sessions: Vec<&str> = r["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["session"].as_str().unwrap())
        .collect();
    assert!(sessions.contains(&"claude-code:22222222-2222-2222-2222-222222222222"));
    assert!(sessions.contains(&"codex:01a2885b-83f0-74f1-8c18-d1e591fa643a"));
    assert!(!sessions.contains(&"claude-code:11111111-1111-1111-1111-111111111111"));

    let r = sb.json(&["search", "merge", "--session", "11111111", "--json"]);
    assert_eq!(r["total"], 2); // the user prompt + the assistant reply

    // OR via keyword and exclusion
    let r = sb.json(&["search", "cache", "OR", "pytest", "--json"]);
    assert_eq!(r["total"], 3); // s2 prompt + s2 reply ("cache") + the codex tool call ("pytest")
    let r = sb.json(&["search", "merge", "--exclude", "cache", "--json"]);
    let sessions: Vec<&str> = r["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["session"].as_str().unwrap())
        .collect();
    assert!(!sessions.contains(&"claude-code:22222222-2222-2222-2222-222222222222"));
    assert!(sessions.contains(&"codex:01a2885b-83f0-74f1-8c18-d1e591fa643a"));

    // pretty output + no-match message
    let pretty = sb.ok(&["search", "merge", "--color", "never", "-n", "3"]);
    assert!(pretty.contains("matching message(s)"));
    assert!(pretty.contains("snippet") || pretty.contains("merge"));
    let none = sb.ok(&["search", "definitely-not-in-the-corpus", "--color", "never"]);
    assert!(none.contains("No messages match"));

    // ---- list ------------------------------------------------------------
    let list = sb.json(&["list", "-n", "10", "--json"]);
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], "01a2885b-83f0-74f1-8c18-d1e591fa643a"); // newest first (2026-12-10)
    assert_eq!(ids[1], "22222222-2222-2222-2222-222222222222");
    assert_eq!(ids[2], "11111111-1111-1111-1111-111111111111");

    let list_agent = sb.json(&["list", "--agent", "claude", "--json"]);
    assert_eq!(list_agent.as_array().unwrap().len(), 2);
    let list_pretty = sb.ok(&["list", "--color", "never"]);
    assert!(list_pretty.contains("RECENT SESSIONS"));

    // ---- show ------------------------------------------------------------
    let show = sb.json(&["show", "11111111", "--json"]);
    assert_eq!(
        show["session"]["key"],
        "claude-code:11111111-1111-1111-1111-111111111111"
    );
    assert_eq!(show["session"]["models"][0], "claude-opus-5-6");
    assert_eq!(show["session"]["tokens_in"], 100);
    assert_eq!(show["messages"].as_array().unwrap().len(), 3);
    let show_pretty = sb.ok(&["show", "11111111", "--color", "never", "-n", "2"]);
    assert!(show_pretty.contains("Session claude-code:11111111"));
    assert!(show_pretty.contains("timeline"));
    assert!(show_pretty.contains("为什么把 merge 逻辑关掉"));
    let prompts = sb.ok(&["show", "11111111", "--color", "never", "--prompts"]);
    assert!(prompts.contains("user prompts (1)"));

    // ---- open / resume --print --------------------------------------------
    let open = sb.ok(&["open", "11111111"]);
    assert!(std::path::Path::new(open.trim()).exists());

    let rp = sb.ok(&["resume", "11111111", "--print"]);
    assert!(rp.contains("claude --resume 11111111-1111-1111-1111-111111111111"));
    assert!(rp.contains("cd \"/work/alpha\"") || rp.contains("cd \"/work/alpha\""));
    let rp = sb.ok(&["resume", "01a2885b", "--print"]);
    assert!(rp.contains("codex resume 01a2885b-83f0-74f1-8c18-d1e591fa643a"));

    // ---- stats -----------------------------------------------------------
    let stats = sb.json(&["stats", "--json"]);
    assert_eq!(stats["sessions"], 3);
    assert_eq!(stats["messages"], 8);
    let stats_pretty = sb.ok(&["stats", "--color", "never"]);
    assert!(stats_pretty.contains("lore stats"));
    assert!(stats_pretty.contains("3 sessions") || stats_pretty.contains(" 3 sessions"));

    // ---- unknown session -------------------------------------------------
    let bad = sb.run(&["show", "zzzz"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("no session matches"));
}

#[test]
fn incremental_sync_pickup_update_and_removal() {
    let sb = Sandbox::new();
    write_claude_session(
        &sb.claude_dir,
        "proj",
        "aaaa0000-0000-0000-0000-000000000001",
        "m1",
        &[("user", "2026-12-01T10:00:00Z", "initial alpha prompt")],
    );

    // First search auto-indexes.
    let r = sb.json(&["search", "alpha", "--json"]);
    assert_eq!(r["total"], 1);
    assert!(sb.lore_home.join("index.bin").exists());

    // Add a second session: the next search picks it up.
    let second = write_claude_session(
        &sb.claude_dir,
        "proj",
        "aaaa0000-0000-0000-0000-000000000002",
        "m1",
        &[("user", "2026-12-02T10:00:00Z", "sighting of a zebra")],
    );
    let r = sb.json(&["search", "zebra", "--json"]);
    assert_eq!(r["total"], 1);
    let idx = sb.json(&["index", "--json"]);
    assert_eq!(idx["added"], 0); // already picked up by the search's auto-sync
    assert_eq!(idx["sessions"], 2);

    // Modify the first session: new message is found, old messages survive.
    let first = sb
        .claude_dir
        .join("proj")
        .join("aaaa0000-0000-0000-0000-000000000001.jsonl");
    let mut content = std::fs::read_to_string(&first).unwrap();
    content.push_str(
        &json!({"type":"user","sessionId":"aaaa0000-0000-0000-0000-000000000001","cwd":"/work/proj","timestamp":"2026-12-03T10:00:00Z","message":{"role":"user","content":"a quokka appears"}}).to_string(),
    );
    content.push('\n');
    std::fs::write(&first, content).unwrap();
    let r = sb.json(&["search", "quokka", "--json"]);
    assert_eq!(r["total"], 1);
    let r = sb.json(&["search", "alpha", "--json"]);
    assert_eq!(
        r["total"], 1,
        "old messages of an updated file must survive"
    );
    let idx = sb.json(&["index", "--json"]);
    assert_eq!(idx["messages"], 3);

    // Delete the second session: it disappears from search.
    std::fs::remove_file(&second).unwrap();
    let r = sb.json(&["search", "zebra", "--json"]);
    assert_eq!(r["total"], 0);
    let idx = sb.json(&["index", "--json"]);
    assert_eq!(idx["sessions"], 1);
    assert_eq!(idx["messages"], 2);

    // --no-sync uses the stored index without looking at the filesystem.
    write_claude_session(
        &sb.claude_dir,
        "proj",
        "aaaa0000-0000-0000-0000-000000000003",
        "m1",
        &[("user", "2026-12-04T10:00:00Z", "a narwhal enters")],
    );
    let r = sb.json(&["search", "narwhal", "--no-sync", "--json"]);
    assert_eq!(r["total"], 0);
    let r = sb.json(&["search", "narwhal", "--json"]);
    assert_eq!(r["total"], 1);
}

#[test]
fn codex_zstd_rollout_and_harness_noise() {
    let sb = Sandbox::new();
    // Build a rollout with harness noise and compress it with a real zstd frame.
    let text = [
        json!({"timestamp":"2026-06-21T01:00:00Z","type":"session_meta","payload":{"id":"019ee5fc-d046-77d1-a26e-38e8b3a20244","session_id":"019ee5fc-d046-77d1-a26e-38e8b3a20244","cwd":"/w/oldproj"}}).to_string(),
        json!({"timestamp":"2026-06-21T01:00:01Z","type":"turn_context","payload":{"model":"gpt-5.2-codex"}}).to_string(),
        json!({"timestamp":"2026-06-21T01:00:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n<cwd>/w/oldproj</cwd>\n</environment_context>"}]}}).to_string(),
        json!({"timestamp":"2026-06-21T01:00:03Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"The following is the Codex agent history added since your last approval. noindexhist"}]}}).to_string(),
        json!({"timestamp":"2026-06-21T01:00:04Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Investigate the wobble in the flux capacitor"}]}}).to_string(),
        json!({"timestamp":"2026-06-21T01:00:05Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The wobble comes from a stale cache."}]}}).to_string(),
        json!({"timestamp":"2026-06-21T01:00:06Z","type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch\n*** Update File: flux.rs\n*** End Patch"}}).to_string(),
    ]
    .join("\n")
        + "\n";
    let compressed = ruzstd::encoding::compress_to_vec(
        text.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let zdir = sb.codex_dir.join("2026").join("06").join("21");
    std::fs::create_dir_all(&zdir).unwrap();
    std::fs::write(
        zdir.join("rollout-2026-06-21T01-00-00-019ee5fc-d046-77d1-a26e-38e8b3a20244.jsonl.zst"),
        compressed,
    )
    .unwrap();

    let idx = sb.json(&["index", "--json"]);
    assert_eq!(idx["sessions"], 1);
    assert_eq!(idx["messages"], 3); // user + assistant + apply_patch tool call

    let r = sb.json(&["search", "wobble", "--json"]);
    assert_eq!(r["total"], 2);
    assert_eq!(
        r["results"][0]["session"],
        "codex:019ee5fc-d046-77d1-a26e-38e8b3a20244"
    );
    assert_eq!(
        r["results"][0]["title"],
        "Investigate the wobble in the flux capacitor"
    );

    // harness-injected text must not be searchable
    let r = sb.json(&["search", "noindexhist", "--json"]);
    assert_eq!(r["total"], 0);
    let r = sb.json(&["search", "environment_context", "--json"]);
    assert_eq!(r["total"], 0);

    // tool call summary is indexed as the tool role
    let r = sb.json(&["search", "apply_patch", "--json"]);
    assert_eq!(r["total"], 1);
    assert_eq!(r["results"][0]["role"], "tool");
    assert!(r["results"][0]["snippet"]
        .as_str()
        .unwrap()
        .contains("flux.rs"));
}

#[cfg(windows)]
fn install_fake_agent(dir: &std::path::Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let body =
        "@echo off\r\necho CWD=%CD%> \"%FAKE_OUT%\"\r\necho ARGS=%*>> \"%FAKE_OUT%\"\r\nexit /b 0\r\n";
    std::fs::write(dir.join(format!("{name}.cmd")), body).unwrap();
}

#[cfg(not(windows))]
fn install_fake_agent(dir: &std::path::Path, name: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\nprintf 'CWD=%s\\nARGS=%s\\n' \"$PWD\" \"$*\" > \"$FAKE_OUT\"\nexit 0\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn resume_runs_the_agent_cli_with_the_session_id() {
    let sb = Sandbox::new();
    // Use a project directory that exists so the child cwd is real.
    let proj = sb.dir.path().join("work-alpha");
    std::fs::create_dir_all(&proj).unwrap();
    let p = sb
        .claude_dir
        .join("alpha")
        .join("11111111-1111-1111-1111-111111111111.jsonl");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let lines = [
        json!({"type":"user","sessionId":"11111111-1111-1111-1111-111111111111","cwd":proj.to_string_lossy(),"timestamp":"2026-12-01T10:00:00Z","message":{"role":"user","content":"hello resume"}}),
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
    sb.ok(&["index", "--quiet"]);

    let fake_bin = sb.dir.path().join("fakebin");
    install_fake_agent(&fake_bin, "claude");
    let out_file = sb.dir.path().join("fake-out.txt");

    let out = std::process::Command::new(BIN)
        .args(["resume", "11111111"])
        .current_dir(sb.dir.path())
        .env("LORE_HOME", &sb.lore_home)
        .env("LORE_CLAUDE_DIR", &sb.claude_dir)
        .env("LORE_CODEX_DIR", &sb.codex_dir)
        .env("HOME", &sb.home)
        .env("USERPROFILE", &sb.home)
        .env("FAKE_OUT", &out_file)
        .env("PATH", {
            let old = std::env::var_os("PATH").unwrap_or_default();
            let mut parts = vec![fake_bin.clone()];
            parts.extend(std::env::split_paths(&old));
            std::env::join_paths(parts).unwrap()
        })
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let recorded = std::fs::read_to_string(&out_file).expect("fake claude did not run");
    assert!(
        recorded.contains("--resume 11111111-1111-1111-1111-111111111111"),
        "args: {recorded}"
    );
    let cwd_line = recorded
        .lines()
        .find(|l| l.starts_with("CWD="))
        .unwrap_or_else(|| panic!("no CWD line in {recorded}"));
    let got_cwd = std::path::PathBuf::from(cwd_line.trim_start_matches("CWD=").trim());
    assert_eq!(
        std::fs::canonicalize(got_cwd).unwrap(),
        std::fs::canonicalize(&proj).unwrap(),
        "resume must run in the session's project directory"
    );

    // Without the program on PATH, resume explains what to run instead.
    let no_path = sb.dir.path().join("empty-bin");
    std::fs::create_dir_all(&no_path).unwrap();
    let out = std::process::Command::new(BIN)
        .args(["resume", "11111111"])
        .current_dir(sb.dir.path())
        .env("LORE_HOME", &sb.lore_home)
        .env("LORE_CLAUDE_DIR", &sb.claude_dir)
        .env("LORE_CODEX_DIR", &sb.codex_dir)
        .env("HOME", &sb.home)
        .env("USERPROFILE", &sb.home)
        .env("PATH", &no_path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("was not found on PATH"), "stderr: {stderr}");
    assert!(stderr.contains("claude --resume 11111111-1111-1111-1111-111111111111"));
}

#[test]
fn subagent_sessions_are_indexed_but_not_resumable() {
    let sb = Sandbox::new();
    // main session + its subagent transcript
    write_claude_session(
        &sb.claude_dir,
        "proj",
        "33333333-3333-3333-3333-333333333333",
        "m1",
        &[(
            "user",
            "2026-12-01T10:00:00Z",
            "main session prompt about orchids",
        )],
    );
    let sub_dir = sb
        .claude_dir
        .join("proj")
        .join("33333333-3333-3333-3333-333333333333")
        .join("subagents");
    std::fs::create_dir_all(&sub_dir).unwrap();
    let sub_lines = [
        json!({"type":"user","sessionId":"33333333-3333-3333-3333-333333333333","agentId":"a1f055cf","isSidechain":true,"cwd":"/work/proj","timestamp":"2026-12-01T10:00:01Z","message":{"role":"user","content":"subagent research on tulips"}}),
        json!({"type":"assistant","sessionId":"33333333-3333-3333-3333-333333333333","agentId":"a1f055cf","isSidechain":true,"cwd":"/work/proj","timestamp":"2026-12-01T10:00:02Z","message":{"model":"m1","content":[{"type":"text","text":"tulips found"}]}}),
    ];
    std::fs::write(
        sub_dir.join("agent-a1f055cf.jsonl"),
        sub_lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();

    let idx = sb.json(&["index", "--json"]);
    assert_eq!(idx["sessions"], 2);

    // Both messages of the subagent transcript are searchable and tagged.
    let r = sb.json(&["search", "tulips", "--json"]);
    assert_eq!(r["total"], 2);
    assert!(r["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| x["agent"] == "claude-subagent"));

    // Plain id / parent prefix resolves to the resumable main session.
    let rp = sb.ok(&["resume", "33333333", "--print"]);
    assert!(rp.contains("claude --resume 33333333-3333-3333-3333-333333333333"));

    // The subagent key itself is not resumable.
    let bad = sb.run(&["resume", "claude-subagent:33333333"]);
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(stderr.contains("subagent transcript"), "stderr: {stderr}");

    let list = sb.json(&["list", "--agent", "subagent", "--json"]);
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[test]
fn cli_help_and_bad_arguments() {
    let sb = Sandbox::new();
    let help = sb.ok(&["--help"]);
    assert!(help.contains("lore search"));
    assert!(help.contains("lore resume"));
    let v = sb.ok(&["--version"]);
    assert!(v.starts_with("lore "));

    let bad = sb.run(&["search", "x", "--since", "nonsense"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--since"));

    // Empty index: search explains what to do instead of failing.
    let r = sb.ok(&["search", "anything", "--color", "never"]);
    assert!(r.contains("index is empty") || r.contains("No messages match"));
}
