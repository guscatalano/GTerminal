//! Tab title suggestions, as the app's "Suggest title…" makes them
//! (main.ts heuristicTitles, fetchAiCandidates, aiAutoTitleTick): guesses
//! from what is on the terminal at once, and, when an endpoint is set, five
//! from a model - Anthropic- or OpenAI-compatible, the app's two flavors,
//! with its prompt. A blank endpoint is AI off: nothing is ever sent.

use regex::Regex;
use serde_json::{Value, json};
use std::sync::OnceLock;

/// The app's default model, kept for parity with its settings page.
pub const DEFAULT_MODEL: &str = "claude-opus-5";

pub const SYSTEM: &str = "You name terminal tabs. Reply with exactly 5 candidate titles, one per line. Each is 2-4 words describing what this terminal session is being used for. No numbering, no quotes, no other text.";

/// Auto-titles: a tab is looked at again only after this long, and only if
/// its output changed; one tab per tick keeps the cost bounded.
pub const AUTO_TICK_SECS: u64 = 120;
pub const AUTO_AGAIN_SECS: u64 = 300;

/// What a request needs, from config.json.
#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint {
    pub base: String,
    pub openai: bool,
    pub key: String,
    pub model: String,
}

pub fn endpoint(config: &Value) -> Option<Endpoint> {
    let s = |k: &str| config.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let base = s("ai_base_url").trim_end_matches('/').to_string();
    if base.is_empty() {
        return None;
    }
    let model = Some(s("ai_model")).filter(|m| !m.is_empty()).unwrap_or_else(|| DEFAULT_MODEL.into());
    Some(Endpoint { base, openai: s("ai_flavor") == "openai", key: s("ai_api_key"), model })
}

pub fn auto_on(config: &Value) -> bool {
    config.get("ai_auto_titles").and_then(|v| v.as_bool()).unwrap_or(false) && endpoint(config).is_some()
}

fn prompt_line() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(?:PS\s+)?[A-Za-z]:[^>]*>\s*(\S.*)$").unwrap())
}

/// The local guesses, in the app's order: program in its folder, the
/// program, the last command typed, the folder, parent/folder, and the
/// shell's own title when it says something. Five at most, no repeats.
pub fn heuristic(cwd: &str, running: &[String], tail: &str, shell_title: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |t: &str| {
        let v: String = t.trim().chars().take(40).collect();
        if !v.is_empty() && !out.iter().any(|o| o.to_lowercase() == v.to_lowercase()) {
            out.push(v);
        }
    };
    let parts = crate::titles::cwd_parts(cwd);
    let tail_dir = parts.last().copied();
    let prog = crate::titles::running_program(running);
    if let (Some(p), Some(t)) = (prog, tail_dir) {
        push(&format!("{p} · {t}"));
    }
    if let Some(p) = prog {
        push(p);
    }
    let lines: Vec<&str> = tail.lines().collect();
    for line in lines.iter().rev().take(30) {
        if let Some(c) = prompt_line().captures(line) {
            let cmd = &c[1];
            let first = cmd.split_whitespace().next().unwrap_or("").to_lowercase();
            if !["exit", "cls", "clear"].contains(&first.as_str()) {
                push(&cmd.split_whitespace().take(3).collect::<Vec<_>>().join(" "));
                break;
            }
        }
    }
    if let Some(t) = tail_dir {
        push(t);
    }
    if parts.len() >= 2 {
        push(&format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]));
    }
    if !shell_title.is_empty() && !crate::titles::is_boring(shell_title) {
        push(shell_title);
    }
    out.truncate(5);
    out
}

/// The app's terminalTail: of the last 80 rows, the ones with something
/// on them, each cut to 200 characters, the last `n` of those.
pub fn tail(text: &str, n: usize) -> String {
    let rows: Vec<&str> = text.lines().collect();
    let from = rows.len().saturating_sub(80);
    let kept: Vec<String> = rows[from..].iter().map(|l| l.trim_end()).filter(|l| !l.is_empty()).map(|l| l.chars().take(200).collect()).collect();
    kept[kept.len().saturating_sub(n)..].join("\n")
}

/// What the model is told about the tab.
pub fn context(cwd: &str, running: &[String], tail: &str) -> String {
    let running = if running.is_empty() { "just the shell".to_string() } else { running.join(", ") };
    let cwd = if cwd.is_empty() { "unknown" } else { cwd };
    let tail = if tail.is_empty() { "(no output yet)" } else { tail };
    format!("Working directory: {cwd}\nRunning programs: {running}\nRecent terminal output:\n{tail}")
}

/// Where the request goes, and its body.
pub fn request(e: &Endpoint, context: &str) -> (String, Value) {
    if e.openai {
        let url = if Regex::new(r"/v\d+$").unwrap().is_match(&e.base) { format!("{}/chat/completions", e.base) } else { format!("{}/v1/chat/completions", e.base) };
        (url, json!({"model": e.model, "max_tokens": 2000, "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": context}]}))
    } else {
        (format!("{}/v1/messages", e.base), json!({"model": e.model, "max_tokens": 2000, "system": SYSTEM, "messages": [{"role": "user", "content": context}]}))
    }
}

/// The reply's text: the first text block (Anthropic), or the first
/// choice's message (OpenAI). A refusal is no titles.
pub fn reply_text(e: &Endpoint, reply: &Value) -> String {
    if e.openai {
        return reply["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
    }
    if reply["stop_reason"] == "refusal" {
        return String::new();
    }
    reply["content"].as_array().and_then(|b| b.iter().find(|b| b["type"] == "text")).and_then(|b| b["text"].as_str()).unwrap_or("").to_string()
}

/// Lines to titles, as the app parses them: list markers and quotes off,
/// five at most, forty characters each.
pub fn parse(raw: &str) -> Vec<String> {
    static LEAD: OnceLock<Regex> = OnceLock::new();
    static QUOTES: OnceLock<Regex> = OnceLock::new();
    let lead = LEAD.get_or_init(|| Regex::new(r#"^[-*\d.)\s]+"#).unwrap());
    let quotes = QUOTES.get_or_init(|| Regex::new(r#"^["']|["']$"#).unwrap());
    raw.split('\n')
        .map(|l| quotes.replace_all(&lead.replace(l.trim(), ""), "").trim().to_string())
        .filter(|l| !l.is_empty())
        .take(5)
        .map(|t| t.chars().take(40).collect())
        .collect()
}

/// Ask. Blocking: off the UI thread.
pub fn fetch(e: &Endpoint, context: &str) -> Result<Vec<String>, String> {
    let (url, body) = request(e, context);
    let mut req = ureq::post(&url).set("content-type", "application/json").timeout(std::time::Duration::from_secs(60));
    if e.openai {
        if !e.key.is_empty() {
            req = req.set("authorization", &format!("Bearer {}", e.key));
        }
    } else {
        req = req.set("x-api-key", if e.key.is_empty() { "none" } else { &e.key }).set("anthropic-version", "2023-06-01");
    }
    let reply: Value = match req.send_json(body) {
        Ok(r) => r.into_json().map_err(|e| e.to_string())?,
        Err(ureq::Error::Status(code, r)) => return Err(format!("{code}: {}", r.into_string().unwrap_or_default())),
        Err(e) => return Err(e.to_string()),
    };
    Ok(parse(&reply_text(e, &reply)))
}

/// Whether auto-titles should look at a tab now: never one named by hand,
/// nor an empty one, nor one looked at in the last five minutes or whose
/// output has not changed since.
pub fn auto_due(named: bool, tail: &str, last: Option<(std::time::Instant, &str)>, now: std::time::Instant) -> bool {
    if named || tail.is_empty() {
        return false;
    }
    match last {
        Some((at, before)) => now.duration_since(at).as_secs() >= AUTO_AGAIN_SECS && before != tail,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn guesses_come_in_the_apps_order() {
        let tail = "PS C:\\repos\\app> npm run dev --watch now\nready on 3000";
        assert_eq!(heuristic("C:\\repos\\app", &r(&["pwsh", "node"]), tail, "Windows PowerShell"), r(&["node · app", "node", "npm run dev", "app", "repos/app"]));
        assert_eq!(heuristic("C:\\repos\\app", &r(&["pwsh"]), "C:\\repos\\app>exit", "deploy"), r(&["app", "repos/app", "deploy"]), "exit is not a command worth naming");
        assert_eq!(heuristic("", &r(&[]), "", "Windows PowerShell"), Vec::<String>::new());
        assert_eq!(heuristic("C:\\App", &r(&[]), "", "app"), r(&["App", "C:/App"]), "no repeats, case aside");
    }

    #[test]
    fn the_tail_is_the_apps() {
        let text = format!("{}\nlast   \n\n", (1..=100).map(|i| format!("r{i}")).collect::<Vec<_>>().join("\n"));
        assert_eq!(tail(&text, 3), "r99\nr100\nlast");
        assert_eq!(tail(&"x".repeat(300), 1).len(), 200);
        assert_eq!(tail("", 30), "");
    }

    #[test]
    fn a_blank_endpoint_is_off() {
        assert_eq!(endpoint(&json!({})), None);
        assert_eq!(endpoint(&json!({"ai_base_url": "  "})), None);
        let e = endpoint(&json!({"ai_base_url": "http://x/"})).unwrap();
        assert_eq!((e.base.as_str(), e.openai, e.model.as_str()), ("http://x", false, DEFAULT_MODEL));
        assert!(!auto_on(&json!({"ai_auto_titles": true})), "auto needs an endpoint");
        assert!(auto_on(&json!({"ai_auto_titles": true, "ai_base_url": "http://x"})));
    }

    #[test]
    fn requests_are_the_apps() {
        let a = endpoint(&json!({"ai_base_url": "https://api.anthropic.com", "ai_model": "m"})).unwrap();
        let (url, body) = request(&a, "ctx");
        assert_eq!(url, "https://api.anthropic.com/v1/messages");
        assert_eq!(body["system"], SYSTEM);
        assert_eq!(body["messages"][0]["content"], "ctx");
        assert_eq!(body["model"], "m");
        let o = endpoint(&json!({"ai_base_url": "http://h/v1", "ai_flavor": "openai"})).unwrap();
        assert_eq!(request(&o, "c").0, "http://h/v1/chat/completions");
        let o = endpoint(&json!({"ai_base_url": "http://h", "ai_flavor": "openai"})).unwrap();
        assert_eq!(request(&o, "c").0, "http://h/v1/chat/completions");
        assert_eq!(request(&o, "c").1["messages"][0]["role"], "system");
    }

    #[test]
    fn replies_are_read_as_the_app_reads_them() {
        let a = endpoint(&json!({"ai_base_url": "http://x"})).unwrap();
        let o = endpoint(&json!({"ai_base_url": "http://x", "ai_flavor": "openai"})).unwrap();
        assert_eq!(reply_text(&a, &json!({"content": [{"type": "thinking"}, {"type": "text", "text": "A\nB"}]})), "A\nB");
        assert_eq!(reply_text(&a, &json!({"stop_reason": "refusal", "content": [{"type": "text", "text": "A"}]})), "");
        assert_eq!(reply_text(&o, &json!({"choices": [{"message": {"content": "C"}}]})), "C");
        assert_eq!(parse("1. \"Build server\"\n- 'Logs'\n\n* Deploy\n2) Four\n3. Five\n6. Six"), r(&["Build server", "Logs", "Deploy", "Four", "Five"]));
        assert_eq!(parse(&"x".repeat(50))[0].len(), 40);
    }

    #[test]
    fn auto_titles_look_again_only_after_a_while_and_a_change() {
        let now = std::time::Instant::now();
        let long_ago = now - std::time::Duration::from_secs(AUTO_AGAIN_SECS + 1);
        let recent = now - std::time::Duration::from_secs(10);
        assert!(auto_due(false, "out", None, now));
        assert!(!auto_due(true, "out", None, now), "named by hand");
        assert!(!auto_due(false, "", None, now), "nothing to go on");
        assert!(!auto_due(false, "new", Some((recent, "old")), now), "too soon");
        assert!(!auto_due(false, "same", Some((long_ago, "same")), now), "unchanged");
        assert!(auto_due(false, "new", Some((long_ago, "old")), now));
    }
}
