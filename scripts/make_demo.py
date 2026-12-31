#!/usr/bin/env python3
"""Render docs/demo.svg (and docs/show.svg) from a real `lore` run.

A throw-away HOME is populated with small, fictional Claude Code and Codex
transcripts; every command below is then executed for real against that HOME
and its actual output is rendered into a terminal-style SVG. Nothing in the
SVG is hand-written.

Usage:
    cargo build --release
    python scripts/make_demo.py [--out docs/demo.svg] [--print]
"""

from __future__ import annotations

import argparse
import html
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

CLAUDE_SESSION = "7f3a9c2e-5b1d-4c1a-9e0f-2a6b8d4c1f77"
CODEX_SESSION = "01a2cadf-286c-7350-a62a-7b80839d35d2"


def find_bin() -> Path:
    env = os.environ.get("LORE_BIN")
    if env:
        return Path(env)
    for rel in (
        "target/release/lore.exe",
        "target/release/lore",
        "target/debug/lore.exe",
        "target/debug/lore",
    ):
        p = ROOT / rel
        if p.exists():
            return p
    raise SystemExit("lore binary not found — run `cargo build --release` first")


# ---------------------------------------------------------------------------
# Fictional transcripts
# ---------------------------------------------------------------------------


def claude_session(home: Path, project: str, session: str, model: str, turns) -> None:
    d = home / ".claude" / "projects" / project
    d.mkdir(parents=True, exist_ok=True)
    cwd = f"C:\\work\\{project}"
    lines = []
    for i, (role, ts, text) in enumerate(turns):
        if role == "user":
            lines.append(
                {
                    "type": "user",
                    "sessionId": session,
                    "cwd": cwd,
                    "gitBranch": "main",
                    "timestamp": ts,
                    "message": {"role": "user", "content": text},
                }
            )
        elif role == "assistant":
            lines.append(
                {
                    "type": "assistant",
                    "sessionId": session,
                    "cwd": cwd,
                    "timestamp": ts,
                    "message": {
                        "model": model,
                        "role": "assistant",
                        "content": [{"type": "text", "text": text}],
                        "usage": {"input_tokens": 1200, "output_tokens": 180},
                    },
                }
            )
        elif role == "tool":
            lines.append(
                {
                    "type": "assistant",
                    "sessionId": session,
                    "cwd": cwd,
                    "timestamp": ts,
                    "message": {
                        "model": model,
                        "role": "assistant",
                        "content": [
                            {
                                "type": "tool_use",
                                "id": f"toolu_{i}",
                                "name": "Bash",
                                "input": {"command": text},
                            }
                        ],
                    },
                }
            )
    (d / f"{session}.jsonl").write_text(
        "\n".join(json.dumps(x, ensure_ascii=False) for x in lines) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    # A custom title, like Claude Code stores it.
    (d / session).mkdir(exist_ok=True)
    (d / session / "custom-title.json").write_text(
        json.dumps({"customTitle": "Debug the flaky merge job"}, ensure_ascii=False),
        encoding="utf-8",
    )


def codex_session(home: Path, session: str, cwd: str, model: str, items) -> None:
    d = home / ".codex" / "sessions" / "2026" / "12" / "31"
    d.mkdir(parents=True, exist_ok=True)
    lines = [
        {
            "timestamp": "2026-12-31T09:00:00Z",
            "type": "session_meta",
            "payload": {"id": session, "session_id": session, "cwd": cwd},
        },
        {
            "timestamp": "2026-12-31T09:00:01Z",
            "type": "turn_context",
            "payload": {"model": model, "cwd": cwd},
        },
    ]
    for kind, ts, text, role in items:
        if kind == "message":
            lines.append(
                {
                    "timestamp": ts,
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": role,
                        "content": [
                            {
                                "type": "input_text" if role == "user" else "output_text",
                                "text": text,
                            }
                        ],
                    },
                }
            )
        elif kind == "call":
            lines.append(
                {
                    "timestamp": ts,
                    "type": "response_item",
                    "payload": {
                        "type": "function_call",
                        "name": "exec_command",
                        "arguments": json.dumps({"cmd": text}),
                    },
                }
            )
    (d / f"rollout-2026-12-31T09-00-00-{session}.jsonl").write_text(
        "\n".join(json.dumps(x, ensure_ascii=False) for x in lines) + "\n",
        encoding="utf-8",
        newline="\n",
    )


def build_fixture(home: Path) -> None:
    claude_session(
        home,
        "payments-api",
        CLAUDE_SESSION,
        "claude-opus-5-6",
        [
            ("user", "2026-12-29T10:12:00Z", "为什么把 merge 逻辑关掉？"),
            (
                "assistant",
                "2026-12-29T10:12:08Z",
                "因为 public store 的 merge 校验一直失败，所以先把 merge 关掉，只保留本地提交。",
            ),
            ("user", "2026-12-29T10:20:00Z", "Add exponential backoff with jitter to submit retry"),
            (
                "assistant",
                "2026-12-29T10:20:12Z",
                "I'll add a BASE_DELAY with jitter to submit_with_retry and cover it with a test.",
            ),
            ("tool", "2026-12-29T10:20:20Z", "cargo test retry -- --nocapture"),
        ],
    )
    claude_session(
        home,
        "docs-site",
        "4c9a1b2d-0f6e-4a8b-9c7d-1e2f3a4b5c6d",
        "claude-sonnet-5-6",
        [
            ("user", "2026-12-30T15:00:00Z", "把 release notes 里的过时截图删掉"),
            ("assistant", "2026-12-30T15:00:09Z", "已删除 docs/assets 下三张过时截图，并更新了引用。"),
        ],
    )
    codex_session(
        home,
        CODEX_SESSION,
        "C:\\work\\billing-web",
        "gpt-5.2-codex",
        [
            ("message", "2026-12-31T09:00:02Z", "Why does the webhook retry twice on 429?", "user"),
            (
                "message",
                "2026-12-31T09:00:09Z",
                "The worker retries on every non-2xx response, and the HTTP client already retries 429 once — so a 429 is retried twice.",
                "assistant",
            ),
            ("call", "2026-12-31T09:00:12Z", "rg -n retry src/webhook", ""),
        ],
    )


class Demo:
    def __init__(self, bin_path: Path, home: Path):
        self.bin = bin_path
        self.home = home
        self.env = os.environ.copy()
        self.env["HOME"] = str(home)
        self.env["USERPROFILE"] = str(home)
        self.env.pop("LORE_HOME", None)
        self.env.pop("LORE_CLAUDE_DIR", None)
        self.env.pop("LORE_CODEX_DIR", None)
        self.lines: list[tuple[str, str]] = []

    def run(self, args: list[str]) -> str:
        r = subprocess.run(
            args,
            cwd=self.home,
            env=self.env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        if r.returncode != 0:
            raise SystemExit(f"command failed ({r.returncode}): {args}\n{r.stdout}\n{r.stderr}")
        return r.stdout

    def cmd(self, display: str, *args: str) -> str:
        out = self.run([str(self.bin), "--color", "always", *args])
        self.lines.append(("cmd", display))
        raw = out.rstrip("\n").split("\n") if out.strip() else []
        while raw and not raw[0].strip():
            raw.pop(0)
        while raw and not raw[-1].strip():
            raw.pop()
        for line in raw:
            self.lines.append(("out", line) if line.strip() else ("gap", ""))
        self.lines.append(("gap", ""))
        return out


def trim_gaps(lines):
    out = list(lines)
    while out and out[0][0] == "gap":
        out.pop(0)
    while out and out[-1][0] == "gap":
        out.pop()
    return out


def build_demo(bin_path: Path):
    tmp = Path(tempfile.mkdtemp(prefix="lore-demo-"))
    home = tmp / "home"
    home.mkdir()
    build_fixture(home)
    demo = Demo(bin_path, home)

    demo.cmd("lore index", "index")
    demo.cmd('lore search "merge 校验"', "search", "merge", "校验")
    demo.cmd('lore search retry', "search", "retry")
    main_part = trim_gaps(demo.lines[:])
    split_at = len(demo.lines)

    demo.cmd("lore show 7f3a9c2e", "show", "7f3a9c2e", "-n", "6")
    demo.cmd("lore resume 7f3a9c2e --print", "resume", "7f3a9c2e", "--print")
    show_part = trim_gaps(demo.lines[split_at:])
    return {"demo": main_part, "show": show_part}, tmp


# ---------------------------------------------------------------------------
# SVG rendering
# ---------------------------------------------------------------------------

ANSI_RE = re.compile(r"\x1b\[([0-9;]*)m")

COLORS = {
    "": "#c9d1d9",
    "1": "#f0f6fc",
    "2": "#6e7681",
    "31": "#ff7b72",
    "32": "#3fb950",
    "33": "#e3b341",
    "35": "#bc8cff",
    "36": "#39c5cf",
    "1;36": "#56d4dd",
    "1;33": "#e3b341",
    "90": "#6e7681",
}
BOLD_FILLS = {"#f0f6fc", "#56d4dd", "#e3b341"}
BG = "#0d1117"
CHROME = "#161b22"
BORDER = "#30363d"
PROMPT_COLOR = "#3fb950"
CMD_COLOR = "#f0f6fc"
MUTED = "#8b949e"

FONT_SIZE = 13.0
LINE_H = 20.0
CHAR_W = 7.85
PAD_X = 22.0
TITLE_H = 36.0
PAD_TOP = 16.0
PAD_BOTTOM = 18.0
MIN_COLS = 88


def ansi_spans(line: str):
    spans = []
    cur = ""
    pos = 0
    for m in ANSI_RE.finditer(line):
        if m.start() > pos:
            spans.append((line[pos : m.start()], cur))
        code = m.group(1)
        cur = "" if code in ("0", "") else code
        pos = m.end()
    if pos < len(line):
        spans.append((line[pos:], cur))
    return spans or [("", "")]


def disp_width(s: str) -> int:
    w = 0
    for ch in s:
        w += 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1
    return w


def render_svg(lines, title: str) -> str:
    rendered = []
    max_cols = MIN_COLS
    for kind, text in lines:
        if kind == "gap":
            rendered.append(None)
            continue
        if kind == "cmd":
            rendered.append([("$ ", PROMPT_COLOR), (text, CMD_COLOR)])
            max_cols = max(max_cols, 2 + disp_width(text))
            continue
        spans = []
        plain = 0
        for chunk, code in ansi_spans(text):
            spans.append((chunk, COLORS.get(code, "#c9d1d9")))
            plain += disp_width(chunk)
        rendered.append(spans)
        max_cols = max(max_cols, plain)

    width = round(PAD_X * 2 + max_cols * CHAR_W)
    height = round(TITLE_H + PAD_TOP + len(rendered) * LINE_H + PAD_BOTTOM)
    mono = (
        "ui-monospace, SFMono-Regular, Menlo, Consolas, 'Liberation Mono', monospace"
    )
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-label="{html.escape(title)}">',
        "<defs>",
        f'<clipPath id="win"><rect x="0.5" y="0.5" width="{width - 1}" height="{height - 1}" rx="12"/></clipPath>',
        "</defs>",
        f'<rect x="0.5" y="0.5" width="{width - 1}" height="{height - 1}" rx="12" fill="{BG}" stroke="{BORDER}"/>',
        '<g clip-path="url(#win)">',
        f'<rect x="0" y="0" width="{width}" height="{TITLE_H}" fill="{CHROME}"/>',
        f'<line x1="0" y1="{TITLE_H}" x2="{width}" y2="{TITLE_H}" stroke="{BORDER}" stroke-width="1"/>',
    ]
    for i, c in enumerate(("#ff5f56", "#ffbd2e", "#27c93f")):
        out.append(f'<circle cx="{20 + i * 20}" cy="{TITLE_H / 2}" r="6" fill="{c}"/>')
    out.append(
        f'<text x="{width / 2}" y="{TITLE_H / 2 + 4}" text-anchor="middle" '
        f'font-family="{mono}" font-size="12" fill="{MUTED}">{html.escape(title)}</text>'
    )
    out.append(f'<g font-family="{mono}" font-size="{FONT_SIZE}">')
    y = TITLE_H + PAD_TOP + FONT_SIZE
    for spans in rendered:
        if spans is not None:
            x = PAD_X
            parts = []
            for chunk, fill in spans:
                if not chunk:
                    continue
                weight = ' font-weight="600"' if fill in BOLD_FILLS else ""
                parts.append(
                    f'<tspan x="{x:.1f}" fill="{fill}"{weight}>{html.escape(chunk)}</tspan>'
                )
                x += disp_width(chunk) * CHAR_W
            out.append(f'<text y="{y:.1f}" xml:space="preserve">{"".join(parts)}</text>')
        y += LINE_H
    out.append("</g>")
    out.append("</g>")
    out.append("</svg>")
    return "\n".join(out) + "\n"


def strip_ansi(s: str) -> str:
    return ANSI_RE.sub("", s)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", default=str(ROOT / "docs" / "demo.svg"))
    ap.add_argument("--print", action="store_true", help="print the captured output as plain text")
    args = ap.parse_args()
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

    bin_path = find_bin()
    parts, tmp = build_demo(bin_path)
    try:
        if args.print:
            for name, lines in parts.items():
                print(f"===== {name} =====")
                for kind, text in lines:
                    if kind == "cmd":
                        print(f"$ {text}")
                    elif kind == "out":
                        print(strip_ansi(text))
                    else:
                        print()
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        svg = render_svg(parts["demo"], "lore — search your coding-agent sessions")
        out_path.write_text(svg, encoding="utf-8")
        print(f"wrote {out_path} ({len(parts['demo'])} lines, {len(svg)} bytes)", file=sys.stderr)
        show_path = out_path.with_name("show.svg")
        show_svg = render_svg(parts["show"], "lore show — one session, and how to resume it")
        show_path.write_text(show_svg, encoding="utf-8")
        print(f"wrote {show_path} ({len(parts['show'])} lines, {len(show_svg)} bytes)", file=sys.stderr)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
