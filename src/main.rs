//! lore — local search for your coding-agent sessions.

mod commands;
mod index;
mod model;
mod parse_claude;
mod parse_codex;
mod search;
#[cfg(test)]
mod testutil;
mod tokenize;
mod util;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use commands::ListOpts;
use index::Paths;
use search::{SearchOpts, SortBy};
use std::time::Instant;
use util::{human_bytes, human_int, pad_right, parse_since, tilde_path, Style};

const LONG_ABOUT: &str = "\
Local search for your coding-agent sessions.

lore indexes Claude Code (~/.claude/projects) and Codex (~/.codex/sessions)
transcripts into a small local index and lets you search them offline:

  lore search \"当时为什么这么做\"        full-text search across every session
  lore search merge --project santa       filters: --project --role --agent --since
  lore show 0389f889                      one session: metadata + timeline
  lore list                               recent sessions
  lore resume 0389f889                    claude --resume <id> in the project
  lore open 0389f889                      print the transcript path
  lore stats                              corpus overview

Queries support \"quoted phrases\", -exclusions and OR / --any. Chinese text is
matched as substrings (CJK bigram index). Nothing leaves your machine: the
index lives in ~/.lore/index.bin.";

#[derive(Parser)]
#[command(
    name = "lore",
    version,
    about = "Local search for your coding-agent sessions — search \"why did we do this?\" and resume",
    long_about = LONG_ABOUT,
    after_help = "Docs & source: https://github.com/EAnge1o/lore"
)]
struct Cli {
    /// When to colourise output
    #[arg(long, global = true, value_enum, default_value_t = ColorChoice::Auto)]
    color: ColorChoice,

    /// Use the index as-is: do not pick up new or changed transcripts first
    #[arg(long, global = true)]
    no_sync: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ColorChoice {
    Auto,
    Always,
    Never,
}

impl ColorChoice {
    fn as_str(self) -> &'static str {
        match self {
            ColorChoice::Auto => "auto",
            ColorChoice::Always => "always",
            ColorChoice::Never => "never",
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Build or refresh the index (incremental: only new or changed transcripts are parsed)
    Index(IndexArgs),
    /// Search your past sessions
    Search(SearchArgs),
    /// Show one session: metadata and timeline
    Show(ShowArgs),
    /// List recent sessions
    #[command(alias = "recent", alias = "ls")]
    List(ListArgs),
    /// Resume a session with its agent CLI (`claude --resume` / `codex resume`)
    Resume(ResumeArgs),
    /// Print the transcript file path of a session
    Open(OpenArgs),
    /// Corpus and index statistics
    Stats(StatsArgs),
}

#[derive(Args)]
struct IndexArgs {
    /// Suppress the first-run progress notice
    #[arg(long)]
    quiet: bool,
    /// Output JSON
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum SortChoice {
    /// BM25 relevance (default)
    Relevance,
    /// Newest first
    Recent,
}

#[derive(Args)]
struct SearchArgs {
    /// Query: words, "quoted phrases", -exclusions, OR / --any
    #[arg(required = true, num_args = 1.., value_name = "QUERY")]
    query: Vec<String>,
    /// Maximum number of results
    #[arg(short = 'n', long, default_value_t = 10)]
    limit: usize,
    /// Only messages with this role: user, assistant, tool (or all)
    #[arg(long)]
    role: Option<String>,
    /// Only sessions whose project path or name contains this
    #[arg(long)]
    project: Option<String>,
    /// Only this session (id or key prefix)
    #[arg(long)]
    session: Option<String>,
    /// Only this agent: claude, codex, subagent (or all)
    #[arg(long)]
    agent: Option<String>,
    /// Only messages at or after this time: 30m, 24h, 7d, 2w or YYYY-MM-DD
    #[arg(long)]
    since: Option<String>,
    /// Exclude messages containing TERM (repeatable); same as -TERM after `--`
    #[arg(short = 'x', long = "exclude", value_name = "TERM")]
    exclude: Vec<String>,
    /// Match any term instead of all (OR)
    #[arg(long)]
    any: bool,
    /// Sort order
    #[arg(long, value_enum, default_value_t = SortChoice::Relevance)]
    sort: SortChoice,
    /// Output JSON
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ShowArgs {
    /// Session id or key, or a unique prefix of it
    target: String,
    /// Number of timeline messages to show
    #[arg(short = 'n', long, default_value_t = 20)]
    limit: usize,
    /// Print full message texts instead of one-line summaries
    #[arg(long)]
    full: bool,
    /// Only show the user prompts
    #[arg(long)]
    prompts: bool,
    /// Output JSON (session metadata + every message)
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ListArgs {
    /// Maximum number of sessions
    #[arg(short = 'n', long, default_value_t = 15)]
    limit: usize,
    /// Only sessions whose project path or name contains this
    #[arg(long)]
    project: Option<String>,
    /// Only this agent: claude, codex, subagent (or all)
    #[arg(long)]
    agent: Option<String>,
    /// Output JSON
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct ResumeArgs {
    /// Session id or key, or a unique prefix of it
    target: String,
    /// Only print the command instead of running it
    #[arg(long)]
    print: bool,
}

#[derive(Args)]
struct OpenArgs {
    /// Session id or key, or a unique prefix of it
    target: String,
}

#[derive(Args)]
struct StatsArgs {
    /// Output JSON
    #[arg(long)]
    json: bool,
}

fn main() {
    let cli = Cli::parse();
    let code = match run(cli) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run(cli: Cli) -> Result<i32> {
    let style = Style::auto(cli.color.as_str());
    let paths = Paths::from_env();
    let sync = !cli.no_sync;

    match cli.cmd {
        Cmd::Index(args) => run_index(&paths, &args, &style),
        Cmd::Search(args) => run_search(&paths, &args, sync, &style),
        Cmd::Show(args) => {
            let (index, _) = index::ensure(&paths, sync, false, false)?;
            commands::cmd_show(
                &index,
                &args.target,
                args.limit,
                args.full,
                args.prompts,
                args.json,
                &style,
            )
        }
        Cmd::List(args) => {
            let (index, _) = index::ensure(&paths, sync, false, false)?;
            let opts = ListOpts {
                limit: args.limit,
                project: args.project,
                agent: args.agent,
                json: args.json,
            };
            commands::cmd_list(&index, &opts, &style)
        }
        Cmd::Resume(args) => {
            let (index, _) = index::ensure(&paths, sync, false, false)?;
            commands::cmd_resume(&index, &args.target, args.print, &style)
        }
        Cmd::Open(args) => {
            let (index, _) = index::ensure(&paths, sync, false, false)?;
            commands::cmd_open(&index, &args.target)
        }
        Cmd::Stats(args) => {
            let (index, _) = index::ensure(&paths, sync, false, false)?;
            commands::cmd_stats(&paths, &index, args.json, &style)
        }
    }
}

fn run_index(paths: &Paths, args: &IndexArgs, style: &Style) -> Result<i32> {
    let (index, report) = index::ensure(paths, true, args.quiet, true)?;
    let report = report.unwrap_or_default();
    let index_bytes = std::fs::metadata(&paths.index_file)
        .map(|m| m.len())
        .unwrap_or(0);

    if args.json {
        let v = serde_json::json!({
            "added": report.added,
            "updated": report.updated,
            "removed": report.removed,
            "unchanged": report.unchanged,
            "sources": report.total_sources,
            "sessions": report.sessions,
            "messages": report.messages,
            "text_bytes": report.text_bytes,
            "took_ms": report.took_ms,
            "index_file": paths.index_file,
            "index_bytes": index_bytes,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }

    let label = |l: &str| style.dim(&pad_right(l, 10));
    let mut out = String::new();
    out.push_str(&format!(
        "{} {}\n\n",
        style.bold("lore index"),
        style.dim(&format!("· {}", tilde_path(&paths.index_file)))
    ));
    out.push_str(&format!(
        "  {}{} transcript files  {}\n",
        label("sources"),
        human_int(report.total_sources as u64),
        style.dim(&format!(
            "({} unchanged · {} added · {} updated · {} removed)",
            report.unchanged, report.added, report.updated, report.removed
        ))
    ));
    out.push_str(&format!(
        "  {}{} sessions · {} messages · {} of text\n",
        label("corpus"),
        human_int(report.sessions as u64),
        human_int(report.messages as u64),
        human_bytes(report.text_bytes as u64)
    ));
    out.push_str(&format!(
        "  {}{} on disk\n",
        label("index"),
        human_bytes(index_bytes)
    ));
    out.push_str(&format!(
        "  {}{}\n",
        label("status"),
        if report.changed() {
            style.green(&format!(
                "updated in {:.1} s",
                report.took_ms as f64 / 1000.0
            ))
        } else {
            style.dim(&format!(
                "up to date ({:.2} s)",
                report.took_ms as f64 / 1000.0
            ))
        }
    ));
    let _ = index;
    print!("{out}");
    Ok(0)
}

fn run_search(paths: &Paths, args: &SearchArgs, sync: bool, style: &Style) -> Result<i32> {
    // Validate arguments before doing any indexing work.
    let since_ms = match &args.since {
        Some(s) => Some(parse_since(s).with_context(|| format!("bad --since `{s}`"))?),
        None => None,
    };
    let (index, _) = index::ensure(paths, sync, false, true)?;
    if index.messages.is_empty() {
        println!(
            "{}",
            style.dim("The index is empty. Use Claude Code or Codex, then run `lore index`.")
        );
        return Ok(0);
    }
    let mut query = args.query.join(" ");
    for ex in &args.exclude {
        let cleaned = ex.replace('"', " ");
        query.push_str(&format!(" -\"{}\"", cleaned.trim()));
    }
    let opts = SearchOpts {
        query: query.clone(),
        limit: args.limit.max(1),
        role: args.role.clone(),
        project: args.project.clone(),
        session: args.session.clone(),
        agent: args.agent.clone(),
        since_ms,
        any: args.any,
        sort: match args.sort {
            SortChoice::Recent => SortBy::Recent,
            SortChoice::Relevance => SortBy::Relevance,
        },
    };
    let t0 = Instant::now();
    let outcome = search::search(&index, &opts)?;
    let took = t0.elapsed().as_millis();

    if args.json {
        let rows = search::results(&index, &outcome, 160);
        let v = serde_json::json!({
            "query": query,
            "total": outcome.total,
            "returned": rows.len(),
            "took_ms": took,
            "results": rows,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        print!("{}", search::render(&index, &outcome, &opts, style));
        if !outcome.hits.is_empty() {
            println!(
                "{}",
                style.dim(&format!(
                    "  searched in {took} ms · lore show <id> · lore resume <id> · lore search --help"
                ))
            );
        }
    }
    Ok(0)
}
