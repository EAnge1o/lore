<div align="center">

# lore

**编程 agent 会话的本地搜索。**

`lore search "当时为什么这么做"` → `lore resume 7f3a9c2e`。
在本机每一段 Claude Code / Codex 会话里找到*当时为什么这么做* —— 离线、毫秒级 —— 然后一步回到那段会话。

[![CI](https://github.com/EAnge1o/lore/actions/workflows/ci.yml/badge.svg)](https://github.com/EAnge1o/lore/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.74+](https://img.shields.io/badge/rust-1.74%2B-orange.svg)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg)

[![lore 演示 —— index、search](docs/demo.svg)](docs/demo.svg)

[English](README.md) · 简体中文

</div>

---

## 问题

你花了一下午和 agent 一起排查一个不稳定的 merge 任务。三周后同样的故障又出现了 ——
而没人记得当初为什么把 merge 逻辑关掉。

答案*其实*就在你磁盘上。Claude Code 把每段会话存在 `~/.claude/projects/**/*.jsonl`，
Codex 把 rollout 存在 `~/.codex/sessions/**/rollout-*.jsonl[.zst]`。用得勤的机器上，这是
**几百个文件、几个 GB 的 JSONL** —— 靠脑子 grep 不现实，而应用本身只让你翻最近的会话。

**lore 把这堆档案变成可搜索的记忆。**

* **一条命令发问** —— `lore search "为什么把 merge 逻辑关掉"` 返回原话、上下文、会话和时间。
* **一条命令回去** —— `lore resume 7f3a9c2e` 在原始项目目录里重开那段会话（`claude --resume <id>` / `codex resume <id>`）。
* **全部本地** —— 单个 Rust 二进制，索引在 `~/.lore/index.bin`，无服务器、无账号、无遥测、没有一行网络代码。
* **两个 agent 通吃** —— Claude Code 会话（含 subagent transcript）和 Codex rollout（含 zstd 压缩的）在同一个索引里。

## 演示

[![lore 演示 —— index、search](docs/demo.svg)](docs/demo.svg)

*演示里的每个字符都是 [`scripts/make_demo.py`](scripts/make_demo.py) 针对一个一次性 HOME 和虚构 transcript 跑出的真实命令输出。*

会话视图与 resume 命令：

[![lore show —— 单段会话与 resume](docs/show.svg)](docs/show.svg)

## 快速开始

**要求：** 构建需要 Rust 1.74+；搜索需要本机已有 Claude Code 和/或 Codex 的会话。

[Releases](https://github.com/EAnge1o/lore/releases) 附有预编译二进制：Linux（x86_64）、macOS（Apple Silicon 与 Intel）、Windows（x86_64）——解压对应压缩包，把 `lore` 放进 `PATH`。也可以从源码构建：

```bash
git clone https://github.com/EAnge1o/lore
cd lore && cargo install --path .

lore index                                   # 建索引（首次：527 个文件 / 1.7 GB 约 12 秒）
lore search "为什么把 merge 逻辑关掉"          # 中英文、代码都能搜
lore search retry --agent codex --since 7d    # 过滤：--agent --role --project --session --since
lore show 7f3a9c2e                            # 这段会话里发生了什么？
lore resume 7f3a9c2e                          # claude --resume 7f3a9c2e-…（在其项目目录里）
```

第一次需要索引的命令会自动建索引 —— 没显式跑过 `lore index` 也能直接 `lore search`。

## 命令

| 命令 | 作用 |
|---|---|
| `lore index [--quiet] [--json]` | 建立或刷新索引。增量：只解析新增或变化的 transcript。 |
| `lore search <query…> [选项]` | 在全部 user prompt、assistant 回复和工具调用里做子串搜索。 |
| `lore show <id 或前缀> [-n N] [--full] [--prompts] [--json]` | 会话元信息 + 时间线；`--prompts` 只看用户 prompt，`--full` 打印全文。 |
| `lore list [-n N] [--project P] [--agent A] [--json]` | 最近的会话，新的在前（别名：`recent`、`ls`）。 |
| `lore resume <id 或前缀> [--print]` | 在会话的项目目录里运行 `claude --resume <id>` 或 `codex resume <id>`；`--print` 只打印命令。 |
| `lore open <id 或前缀>` | 打印 transcript 文件路径（方便 `less` 或编辑器打开）。 |
| `lore stats [--json]` | 语料总览：会话、消息、项目、模型、索引大小。 |

全局选项：`--color auto|always|never`、`--no-sync`（直接用已存索引，不先同步变化）。

### 搜索选项

| 选项 | 含义 |
|---|---|
| `-n, --limit N` | 最多返回多少条（默认 10）。 |
| `--role user\|assistant\|tool` | 只看某种角色的消息。 |
| `--agent claude\|codex\|subagent` | 只看某个 agent 的会话（`claude` 指 Claude Code 主会话）。 |
| `--project SUBSTR` | 只看项目路径或项目名包含 `SUBSTR` 的会话。 |
| `--session PREFIX` | 只看某一段会话（id 或 key 前缀）。 |
| `--since 30m\|24h\|7d\|2w\|YYYY-MM-DD` | 只看该时间之后的消息。 |
| `--any` | 词项之间用 OR 而不是 AND（查询里裸写 `OR` 同效）。 |
| `-x, --exclude TERM` | 排除包含 `TERM` 的消息（可重复）。 |
| `--sort relevance\|recent` | BM25 相关度（默认）或按时间倒序。 |
| `--json` | 机器可读输出（query、total、took_ms、results[]）。 |
| `--no-sync` | 搜索前跳过自动增量同步。 |

### 查询语法

```
lore search retry backoff            # 两个词都要有（AND，顺序不限）
lore search "public store"           # 引号短语
lore search 当时为什么                # 中文按子串匹配，不需要分词
lore search merge --exclude legacy   # 排除含 legacy 的消息
lore search cache OR pytest          # 任一词
lore search -- merge -legacy         # 原始写法：`--` 之后的内容全部属于查询
```

匹配是**大小写不敏感的子串搜索**，英文与中文一致：

* 英文单词按重叠的字符 **trigram** 建索引 —— `retry` 能找到 `retrying`，`merge` 能找到 `merger`、`merge_pipeline`；
* 中文按 **unigram + bigram** 建索引 —— `当时为什么` 按短语命中，单字（如 `税`）也能搜；
* 1–2 个字符或纯标点的词项走全量扫描验证 —— 精确，只是不走索引。

## 工作原理

```mermaid
flowchart LR
    subgraph sources["磁盘上的 transcript（只读）"]
        CC["~/.claude/projects/**/*.jsonl<br/>主会话 + subagent 会话"]
        CX["~/.codex/sessions/**/rollout-*.jsonl[.zst]"]
    end
    CC --> P["解析器<br/>claude · codex（纯 Rust zstd）"]
    CX --> P
    P --> I[("~/.lore/index.bin<br/>sessions · messages · postings")]
    I --> S["lore search<br/>候选 → 精确验证 → BM25"]
    I --> SH["lore show / list / stats"]
    I --> R["lore resume<br/>claude --resume · codex resume"]
```

1. **发现与解析** —— `lore index` 遍历两个 transcript 根目录。每个文件的 `(size, mtime)` 与已存状态比较，
   只解析新增或变化的文件。Claude Code transcript 提取用户 prompt、assistant 文本、`tool_use` 摘要
   （`Edit: path`、`Bash: command`…）、模型、token 用量和自定义标题；Codex rollout 提取 `message`、
   `function_call`、`custom_tool_call`，并过滤 harness 注入的"用户"消息（`<environment_context>`、历史回放等）。
2. **建索引** —— 消息被切成 64 位 FNV-1a token 哈希（不为每个 token 分配字符串），写入倒排索引。
   整个索引是一个 bincode 文件 `~/.lore/index.bin`，原子写入。
3. **搜索** —— 查询解析成词项；postings 缩小候选集；每个候选再做**精确的大小写不敏感子串检查**，
   所以索引既不会凭空造出匹配也不会漏掉匹配。通过的消息用 BM25 排序（角色权重：user 1.25、assistant 1.0、tool 0.75）。
4. **Resume** —— 查到会话 id 与项目目录，用正确的 resume 参数在那里启动 agent CLI。

完整设计（数据模型、分词、增量同步、同一会话多文件、边界情况）见 [`docs/DESIGN.md`](docs/DESIGN.md)。

### 真实数字

作者机器（Windows，release 构建）上对 527 个 transcript 文件的实测：

| | |
|---|---|
| 来源 | 153 段 Claude Code 会话 · 19 个 subagent transcript · 354 个 Codex rollout（其中 276 个 zstd） |
| 语料 | 345 段会话 · 93,466 条消息 · 22.5 MB 可搜索文本 |
| 索引 | `~/.lore/index.bin`，105 MB |
| 首次全量索引 | **11.6 s**（解析 11.6 s + postings 0.5 s + 保存 0.2 s） |
| 无变化的增量检查 | **0.01 s** |
| 有实时 transcript 变化 | 解析 0.06 s + postings 0.33 s + 保存 0.1 s |
| `lore search`（含加载索引） | **约 0.25 s**，查询本身 < 5 ms |
| `lore show` / `lore list` | 即使 transcript 有变化也约 0.35 s（不重建 postings） |

索引只是缓存：随时删掉 `~/.lore/index.bin`，它会从源文件重建。

## 数据来源

| 来源 | 路径 | 索引内容 |
|---|---|---|
| Claude Code | `~/.claude/projects/<project>/<session>.jsonl` | 用户 prompt、assistant `text` 块、`tool_use` 摘要、模型、token 用量、`custom-title` / `custom-title.json` |
| Claude Code subagent | `…/<session>/subagents/**/*.jsonl` | 同上，标记为 `claude-subagent`，可搜但不可直接 resume |
| Codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` | `message`（user/assistant）、`function_call`（`exec_command: …`）、`custom_tool_call`（`apply_patch: file, …`） |
| Codex（旧版） | `….jsonl.zst` | 同上，用纯 Rust 的 `ruzstd` 解压 —— 支持多帧拼接的流 |

刻意不索引：`thinking` / `reasoning` 块、工具**输出**（`tool_result`、`function_call_output`）、附件和图片、
Codex harness 噪声。它们占掉大部分字节，对"当时为什么这么做"帮助很小。

环境变量覆盖（测试也用它）：`LORE_HOME`（默认 `~/.lore`）、`LORE_CLAUDE_DIR`（默认 `~/.claude/projects`）、
`LORE_CODEX_DIR`（默认 `~/.codex/sessions`）、`LORE_DEBUG=1`（stderr 输出耗时）。

## Resume

```console
$ lore resume 7f3a9c2e --print
cd "C:\work\payments-api" && claude --resume 7f3a9c2e-5b1d-4c1a-9e0f-2a6b8d4c1f77

$ lore resume 01a2cadf --print
cd "C:\work\billing-web" && codex resume 01a2cadf-286c-7350-a62a-7b80839d35d2
```

不带 `--print` 时，`lore resume` 会在记录的项目目录里启动 agent CLI（项目目录已不存在时回退到当前目录并给出警告）。
CLI 不在 `PATH` 上时，lore 打印手动运行的命令并以状态码 1 退出。Subagent transcript 不能单独 resume ——
lore 会指向它的父会话。

## 隐私

* **数据不出本机。** lore 没有任何网络代码。
* 索引在 `~/.lore/index.bin`，包含会话的可搜索文本 —— 像对待 transcript 本身一样对待它。
* Transcript 文件永远只以只读方式打开。`lore resume` 是唯一会启动其它进程的命令，而且只在你主动调用时。

## 诚实的限制

* **只有词法搜索** —— 没有向量/语义相似度（暂时）。它找到你记得自己说过的，而不是你心里想的。
* **并非所有内容都进索引** —— thinking/reasoning、工具输出、附件、图片跳过。
* **Token 用量**只来自 Claude Code transcript（未解析 Codex 的用量记录）。
* **跨多个 rollout 文件的 Codex 会话**会合并成一段会话；消息数与时间范围按合并后的消息重算，
  标题/模型取最近解析的那个文件。
* **单字 / 标点查询**会扫描全部消息（精确，但不走索引）。
* **索引是缓存** —— Claude Code 正在写当前会话时，搜索会吸收这次变化，代价是一次 postings 重建（上述语料约 0.3 s）。
* **Resume 需要 agent CLI** 在 `PATH` 上（`claude`、`codex`）；Windows 下按 `PATHEXT` 查找。
* **格式漂移** —— 如果 Claude Code 或 Codex 改了 transcript 结构，解析器可能跳过新的记录类型；
  未知记录一律忽略、不会出错。提升 `INDEX_VERSION` 后旧索引会自动重建。

## 路线图

- [ ] 混合搜索：向量 + 词法（例如接 [engram](https://github.com/EAnge1o/engram)）
- [ ] `lore mcp` —— 把 `search` / `show` 暴露成 MCP server，让 agent 能查自己的历史会话
- [ ] 交互式 TUI（`lore tui`）：预览窗格 + 一键 resume
- [ ] `lore export` —— 把命中的会话导出成 markdown/JSON 摘要
- [ ] 按项目 / 会话的统计与"决策日志"抽取
- [ ] 更多 agent（Gemini CLI、Cursor、Copilot CLI 的 transcript）

欢迎提想法、报 bug、发 PR —— 见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 开发

```bash
cargo build --release          # 产物在 target/release/lore
cargo test                     # 32 个单元测试 + 6 个端到端测试
cargo clippy --all-targets -- -D warnings
python scripts/make_demo.py    # 从真实运行重新生成 docs/demo.svg 与 docs/show.svg
```

代码布局：`src/parse_claude.rs`、`src/parse_codex.rs`（transcript 解析）、`src/tokenize.rs`
（trigram/CJK 分词 + 查询解析）、`src/index.rs`（发现、增量同步、postings）、
`src/search.rs`（候选 → 验证 → BM25 → 摘要）、`src/commands.rs`（`show`、`list`、`stats`、`resume`、`open`）、
`src/main.rs`（CLI）。端到端测试在 `tests/e2e.rs`，用合成 transcript 目录驱动真实二进制。

## 许可证

[MIT](LICENSE) © 2026 E'Angelo
