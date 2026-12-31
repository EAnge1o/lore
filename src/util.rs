//! Small shared helpers: terminal colours, time formatting, path helpers.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// Minimal ANSI styling that respects `--color` / `NO_COLOR` / TTY detection.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub enabled: bool,
}

impl Style {
    pub fn auto(choice: &str) -> Style {
        let enabled = match choice {
            "always" => true,
            "never" => false,
            _ => std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        };
        Style { enabled }
    }

    pub fn paint(&self, code: &str, text: &str) -> String {
        if self.enabled && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn bold(&self, t: &str) -> String {
        self.paint("1", t)
    }
    pub fn dim(&self, t: &str) -> String {
        self.paint("2", t)
    }
    pub fn green(&self, t: &str) -> String {
        self.paint("32", t)
    }
    pub fn yellow(&self, t: &str) -> String {
        self.paint("33", t)
    }
    pub fn magenta(&self, t: &str) -> String {
        self.paint("35", t)
    }
    pub fn cyan(&self, t: &str) -> String {
        self.paint("36", t)
    }
    pub fn bold_cyan(&self, t: &str) -> String {
        self.paint("1;36", t)
    }
    /// Highlight for matched query terms in snippets.
    pub fn highlight(&self, t: &str) -> String {
        if self.enabled {
            format!("\x1b[1;33m{t}\x1b[0m")
        } else {
            format!("[{t}]")
        }
    }
}

/// Truncate to `max` characters (not bytes), appending an ellipsis when cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Collapse every run of whitespace into a single space and trim.
pub fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn short_id(s: &str) -> String {
    s.chars().take(8).collect()
}

/// Format an RFC 3339 timestamp as `YYYY-MM-DD HH:MM` (UTC).
pub fn fmt_ts(ts: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(ts) {
        Ok(dt) => dt
            .with_timezone(&chrono::Utc)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
        Err(_) => ts.to_string(),
    }
}

/// Format an RFC 3339 timestamp as `YYYY-MM-DD`.
pub fn fmt_date(ts: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(ts) {
        Ok(dt) => dt
            .with_timezone(&chrono::Utc)
            .format("%Y-%m-%d")
            .to_string(),
        Err(_) => ts.chars().take(10).collect(),
    }
}

/// Format an RFC 3339 timestamp as `HH:MM:SS` (UTC).
pub fn fmt_time(ts: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(ts) {
        Ok(dt) => dt
            .with_timezone(&chrono::Utc)
            .format("%H:%M:%S")
            .to_string(),
        Err(_) => ts.to_string(),
    }
}

/// Parse an RFC 3339 timestamp into UTC milliseconds; 0 on failure.
pub fn ts_millis(ts: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

/// Current time as RFC 3339 UTC with millisecond precision.
pub fn now_rfc3339() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    match chrono::DateTime::<chrono::Utc>::from_timestamp(dur.as_secs() as i64, dur.subsec_nanos())
    {
        Some(dt) => dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        None => String::new(),
    }
}

/// RFC 3339 UTC string for a millisecond timestamp.
#[allow(dead_code)]
pub fn rfc3339_from_millis(ms: i64) -> String {
    match chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms) {
        Some(dt) => dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        None => String::new(),
    }
}

/// Parse a `--since` value: `30m`, `24h`, `7d`, `2w`, or an ISO date `YYYY-MM-DD`
/// (interpreted as the start of that day, UTC). Returns epoch milliseconds.
pub fn parse_since(spec: &str) -> anyhow::Result<i64> {
    let s = spec.trim();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Ok(days) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let dt = days.and_hms_opt(0, 0, 0).unwrap();
        return Ok(dt.and_utc().timestamp_millis());
    }
    let (num, unit) = s.split_at(s.len().saturating_sub(1));
    let n: i64 = num.parse().map_err(|_| {
        anyhow::anyhow!("invalid --since `{spec}` — use 30m, 24h, 7d, 2w or YYYY-MM-DD")
    })?;
    let ms = match unit {
        "m" => n * 60_000,
        "h" => n * 3_600_000,
        "d" => n * 86_400_000,
        "w" => n * 7 * 86_400_000,
        _ => anyhow::bail!("invalid --since `{spec}` — use 30m, 24h, 7d, 2w or YYYY-MM-DD"),
    };
    Ok(now - ms)
}

/// `1284` → `1,284`
pub fn human_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `1284` → `1.3k`, `1_284_000` → `1.3M`
pub fn human_compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        human_int(n)
    }
}

/// `612` → `612 B`, `24840` → `24.8 KB`, `105_300_000` → `105.3 MB`
pub fn human_bytes(n: u64) -> String {
    const KB: f64 = 1000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let f = n as f64;
    if f >= GB {
        format!("{:.1} GB", f / GB)
    } else if f >= MB {
        format!("{:.1} MB", f / MB)
    } else if f >= KB {
        format!("{:.1} KB", f / KB)
    } else {
        format!("{n} B")
    }
}

/// Replace the home directory prefix with `~` for display.
pub fn tilde_path(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if let Some(home) = home_dir() {
        let h = home.to_string_lossy().replace('\\', "/");
        if let Some(rest) = s.strip_prefix(&h) {
            if rest.is_empty() {
                return "~".into();
            }
            if rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    s
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Last path component of a project directory (handles `/` and `\`).
pub fn project_name(cwd: &str) -> String {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return cwd.to_string();
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

/// Pad on the right to `width` characters.
pub fn pad_right(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_and_normalize() {
        assert_eq!(truncate_chars("hello", 4), "hel…");
        assert_eq!(truncate_chars("你好世界", 3), "你好…");
        assert_eq!(normalize_ws("  a\n b\tc  "), "a b c");
    }

    #[test]
    fn time_helpers() {
        assert_eq!(fmt_ts("2026-12-31T09:12:04Z"), "2026-12-31 09:12");
        assert_eq!(fmt_time("2026-12-31T09:12:04.500Z"), "09:12:04");
        assert_eq!(fmt_date("2026-12-31T09:12:04Z"), "2026-12-31");
        assert!(ts_millis("2026-12-31T09:12:04.500Z") > ts_millis("2026-12-31T09:12:04Z"));
        assert_eq!(rfc3339_from_millis(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn since_parsing() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let week = parse_since("7d").unwrap();
        assert!((now - week - 7 * 86_400_000).abs() < 5_000);
        let day = parse_since("2026-12-01").unwrap();
        assert_eq!(rfc3339_from_millis(day), "2026-12-01T00:00:00Z");
        assert!(parse_since("nonsense").is_err());
    }

    #[test]
    fn number_and_path_helpers() {
        assert_eq!(human_int(1284), "1,284");
        assert_eq!(human_compact(1284), "1,284");
        assert_eq!(human_compact(12_840), "12.8k");
        assert_eq!(human_compact(1_284_000), "1.3M");
        assert_eq!(human_bytes(612), "612 B");
        assert_eq!(human_bytes(24_840), "24.8 KB");
        assert_eq!(human_bytes(105_300_000), "105.3 MB");
        assert_eq!(project_name("C:\\claude projects\\santa\\"), "santa");
        assert_eq!(project_name("/home/u/code/lore"), "lore");
    }
}
