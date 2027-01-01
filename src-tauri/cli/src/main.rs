//! `gterminal-cli`: GTerminal's sessions from a command line, for scripts
//! and for agents driving agents (docs/cli.md).
//!
//! A thin client over the session daemon's socket, as the window is: the
//! port and token from the state folder, one JSON request per line. It
//! never starts a daemon - that is the app's to do, with the shells it
//! owns - so with GTerminal not running it says so and stops.
//!
//! Exit codes: 0 done, 1 an error, 2 `wait` timed out, 3 the session ended
//! (or does not exist) while waiting.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const USAGE: &str = "\
gterminal-cli: GTerminal's sessions from the command line

  gterminal-cli ls [--json]
  gterminal-cli new [--cwd <dir>] [--name <name>] [--shell <shell>] [-- <command>...]
  gterminal-cli send <id> <text> [--enter]
  gterminal-cli read <id> [--lines <n>]
  gterminal-cli wait <id> [--state blocked,done] [--timeout 10m]
  gterminal-cli report --state <state> [--agent <name>] [--message <text>] [--id <id>]
  gterminal-cli name <id> [<name>]
  gterminal-cli kill <id> [--now]
  gterminal-cli task new --name <name> [--cwd <dir>] [--agent claude|codex|opencode|shell]
                         [--base <branch>] [--setup <command>] [--no-env] [--json]
                         [--prompt <text> | -- <prompt>...]
  gterminal-cli task changes <id> [--json]
  gterminal-cli task diff <id> [<file>]
  gterminal-cli task finish <id> [--force]

A session is its number, as `ls` shows it, or its name.
Exit codes: 0 done, 1 error, 2 wait timed out, 3 the session ended.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run(&args, &mut std::io::stdout()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("gterminal-cli: {e}");
            1
        }
    };
    std::process::exit(code);
}

// ── talking to the daemon ──────────────────────────────────────────────

/// The state folder: GTERMINAL_DIR when a session set it (it is the one
/// the session's own daemon uses), else this build's.
fn state_dir() -> PathBuf {
    std::env::var_os("GTERMINAL_DIR").map(PathBuf::from).unwrap_or_else(gterminal_core::mux::state_dir)
}

/// A connection with the token said, ready for requests.
fn connect() -> Result<BufReader<TcpStream>, String> {
    let dir = state_dir();
    let port: u16 = std::fs::read_to_string(dir.join("daemon.port"))
        .map_err(|_| "GTerminal is not running (no session daemon)".to_string())?
        .trim()
        .parse()
        .map_err(|_| "the daemon's port file cannot be read".to_string())?;
    let token = std::fs::read_to_string(dir.join("daemon.token")).unwrap_or_default();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|_| "GTerminal is not running (its daemon does not answer)".to_string())?;
    stream.set_nodelay(true).ok();
    // The greeting: a token alone gets no reply.
    writeln!(stream, "{}", json!({"token": token.trim()})).map_err(|e| e.to_string())?;
    Ok(BufReader::new(stream))
}

fn send_line(c: &mut BufReader<TcpStream>, req: &Value) -> Result<(), String> {
    writeln!(c.get_mut(), "{req}").map_err(|e| e.to_string())
}

fn read_line(c: &mut BufReader<TcpStream>) -> Result<Value, String> {
    let mut line = String::new();
    let n = c.read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("the daemon closed the connection".into());
    }
    serde_json::from_str(line.trim()).map_err(|e| format!("bad reply: {e}"))
}

/// One request, one reply; an `ok: false` reply is an error.
fn request(req: Value) -> Result<Value, String> {
    let mut c = connect()?;
    send_line(&mut c, &req)?;
    let v = read_line(&mut c)?;
    if v.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(v.get("error").and_then(Value::as_str).unwrap_or("refused").to_string());
    }
    Ok(v)
}

fn list() -> Result<(Vec<Value>, Vec<String>), String> {
    let v = request(json!({"cmd": "list"}))?;
    let can = v.get("can").and_then(Value::as_array).map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect()).unwrap_or_default();
    Ok((v.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default(), can))
}

/// Stop with a clear word when the daemon is too old for a request.
fn needs(can: &[String], what: &str) -> Result<(), String> {
    if can.iter().any(|c| c == what) {
        Ok(())
    } else {
        Err(format!("the running GTerminal is too old for this (its daemon cannot `{what}`); restart it after updating"))
    }
}

// ── arguments ──────────────────────────────────────────────────────────

/// `--flag value` out of `args`, removing both.
fn take_opt(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    match args.iter().position(|a| a == flag) {
        None => Ok(None),
        Some(i) if i + 1 < args.len() => {
            let v = args.remove(i + 1);
            args.remove(i);
            Ok(Some(v))
        }
        Some(_) => Err(format!("{flag} needs a value")),
    }
}

/// `--flag` out of `args`, removing it.
fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    match args.iter().position(|a| a == flag) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}

/// `new`'s options and its command. Everything after `--` is the command;
/// so is whatever is left once the options are taken, because PowerShell
/// removes a bare `--` before running a program, and `new -- claude`
/// typed there arrives as `new claude`.
///
/// The shell runs the command as one line, so a word with a space in it
/// (`claude "fix the test"`, which arrives as `claude` and `fix the test`)
/// is quoted again, or the shell would split it. A single word is taken
/// as the whole line as given: `new "git log -3"` runs git.
pub fn new_args(mut args: Vec<String>) -> Result<(Option<String>, Option<String>, Option<String>, Option<String>), String> {
    let after = args.iter().position(|a| a == "--").map(|i| args.split_off(i)[1..].to_vec()).unwrap_or_default();
    let cwd = take_opt(&mut args, "--cwd")?;
    let name = take_opt(&mut args, "--name")?;
    let shell = take_opt(&mut args, "--shell")?;
    if let Some(bad) = args.iter().find(|a| a.starts_with("--")) {
        return Err(format!("new: no option {bad}"));
    }
    let words: Vec<String> = args.into_iter().chain(after).collect();
    let command = if words.len() == 1 { words[0].clone() } else { words.iter().map(|w| quote_word(w)).collect::<Vec<_>>().join(" ") };
    Ok((cwd, name, shell, (!command.trim().is_empty()).then_some(command)))
}

/// `task new`'s options, and its prompt: what follows `--`, or the words
/// left once the options are taken (PowerShell removes a bare `--`).
pub fn task_args(mut args: Vec<String>) -> Result<gterminal_core::git::TaskRequest, String> {
    let after = args.iter().position(|a| a == "--").map(|i| args.split_off(i)[1..].to_vec()).unwrap_or_default();
    let name = take_opt(&mut args, "--name")?.ok_or("task new needs --name")?;
    let dir = take_opt(&mut args, "--cwd")?.unwrap_or_else(|| ".".into());
    let agent = take_opt(&mut args, "--agent")?.unwrap_or_else(|| "claude".into());
    if !gterminal_core::git::AGENTS.iter().any(|(a, _)| *a == agent) {
        return Err(format!("task new: no agent {agent} (claude, codex, opencode or shell)"));
    }
    let base = take_opt(&mut args, "--base")?;
    let setup = take_opt(&mut args, "--setup")?;
    let copy_env = !take_flag(&mut args, "--no-env");
    let given = take_opt(&mut args, "--prompt")?;
    if let Some(bad) = args.iter().find(|a| a.starts_with("--")) {
        return Err(format!("task new: no option {bad}"));
    }
    let prompt = given.into_iter().chain(args).chain(after).collect::<Vec<_>>().join(" ");
    Ok(gterminal_core::git::TaskRequest { dir, name, base, agent, prompt, setup, shell: String::new(), copy_env })
}

/// A session's folder, for the task commands.
fn session_cwd(which: &str) -> Result<(u32, String), String> {
    let (sessions, _) = list()?;
    let id = resolve(&sessions, which)?;
    let cwd = sessions.iter().find(|s| s["id"].as_u64() == Some(id as u64)).and_then(|s| s["cwd"].as_str()).unwrap_or("").to_string();
    if cwd.is_empty() {
        return Err(format!("session {id} has not said which folder it is in"));
    }
    Ok((id, cwd))
}

fn task(mut args: Vec<String>, out: &mut dyn Write) -> Result<i32, String> {
    use gterminal_core::git;
    let w = |out: &mut dyn Write, s: &str| writeln!(out, "{s}").map_err(|e| e.to_string());
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    match sub.as_str() {
        "new" => {
            let json = take_flag(&mut args, "--json");
            let mut r = task_args(args)?;
            let (_, can) = list()?;
            needs(&can, "name")?;
            r.dir = std::fs::canonicalize(&r.dir).map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_string()).unwrap_or(r.dir);
            let config = gterminal_core::mux::read_config();
            let shell = config["default_shell"].as_str().filter(|s| !s.is_empty() && *s != "auto").map(str::to_string);
            r.shell = shell.clone().unwrap_or_default();
            // The setup command remembered for the repo, unless one was given.
            // Not written back: the window owns the config file.
            if r.setup.is_none() {
                if let Some(i) = git::info(std::path::Path::new(&r.dir)) {
                    r.setup = git::setup_for(&config, &i.main);
                }
            }
            let started = git::start_task(&r)?;
            let command = (!started.command.is_empty()).then(|| started.command.clone());
            let v = request(json!({"cmd": "create", "cols": 120, "rows": 30, "shell": shell, "cwd": started.task.path, "command": command, "headless": true}))?;
            let id = v["id"].as_u64().ok_or("the daemon did not say which session it made")? as u32;
            request(json!({"cmd": "name", "id": id, "name": r.name.trim()}))?;
            if json {
                let mut j = serde_json::to_value(&started).unwrap_or_default();
                j["id"] = id.into();
                w(out, &serde_json::to_string_pretty(&j).unwrap_or_default())?;
            } else {
                w(out, &id.to_string())?;
            }
            Ok(0)
        }
        "changes" => {
            let json = take_flag(&mut args, "--json");
            let [which] = <[String; 1]>::try_from(args).map_err(|_| "task changes <id> [--json]".to_string())?;
            let (_, cwd) = session_cwd(&which)?;
            let changes = git::changes(std::path::Path::new(&cwd))?;
            if json {
                w(out, &serde_json::to_string_pretty(&changes).unwrap_or_default())?;
            } else {
                for c in &changes {
                    let counts = match (c.added, c.removed) {
                        (Some(a), Some(r)) => format!("+{a} -{r}"),
                        _ => "binary".into(),
                    };
                    w(out, &format!("{:<2} {:<10} {}", c.status, counts, c.path))?;
                }
            }
            Ok(0)
        }
        "diff" => {
            let which = if args.is_empty() { return Err("task diff <id> [<file>]".into()) } else { args.remove(0) };
            let (_, cwd) = session_cwd(&which)?;
            let dir = std::path::Path::new(&cwd);
            let files: Vec<String> = match args.first() {
                Some(f) => vec![f.clone()],
                None => git::changes(dir)?.into_iter().map(|c| c.path).collect(),
            };
            for f in files {
                write!(out, "{}", git::diff(dir, &f)?).map_err(|e| e.to_string())?;
            }
            Ok(0)
        }
        "finish" => {
            let force = take_flag(&mut args, "--force");
            let [which] = <[String; 1]>::try_from(args).map_err(|_| "task finish <id> [--force]".to_string())?;
            let (_, cwd) = session_cwd(&which)?;
            let info = git::info(std::path::Path::new(&cwd)).ok_or("not in a git repository")?;
            let root = std::path::Path::new(&info.root);
            let left = git::task_leftovers(root)?;
            if !left.branch.starts_with(git::TASK_PREFIX) {
                return Err(format!("{} is not a task (its branch is {})", info.root, left.branch));
            }
            if !force && !left.none() {
                return Err(format!("not finished: {} would be lost; commit or merge them, or pass --force to delete them", left.lost()));
            }
            // Its sessions end first: Windows keeps a folder that a shell
            // is in, and their folder is about to go.
            let (sessions, _) = list()?;
            for s in &sessions {
                if s["cwd"].as_str().is_some_and(|c| git::is_inside(c, &info.root)) {
                    if let Some(id) = s["id"].as_u64() {
                        // The second ends it at once; the first may already have.
                        let _ = request(json!({"cmd": "kill", "id": id}));
                        let _ = request(json!({"cmd": "kill", "id": id}));
                    }
                }
            }
            git::remove_task(root, force)?;
            w(out, &format!("finished: removed {} and {}", info.root, left.branch))?;
            Ok(0)
        }
        _ => Err("task new|changes|diff|finish (see gterminal-cli --help)".into()),
    }
}

/// `send`'s session and text. The text may come as several words, joined
/// with spaces: Windows PowerShell 5.1 splits an argument with double
/// quotes inside it (`'echo "hi there"'`) into several before the program
/// sees it, and `send 3 echo hi` is what anyone would type anyway.
pub fn send_args(mut args: Vec<String>) -> Result<(String, String), String> {
    if args.len() < 2 {
        return Err("send <id> <text> [--enter]".into());
    }
    let which = args.remove(0);
    Ok((which, args.join(" ")))
}

/// One word of a command line, quoted if the shell would split it. Both
/// shells GTerminal starts (PowerShell and cmd) read "..." as one word.
fn quote_word(w: &str) -> String {
    if w.is_empty() || (w.chars().any(char::is_whitespace) && !w.contains('"')) {
        format!("\"{w}\"")
    } else {
        w.to_string()
    }
}

/// `--state`'s states: `blocked,done`, and also `blocked done`, which is
/// what PowerShell makes of an unquoted `blocked,done` (an array, passed
/// as two arguments). Only state words are taken after the first.
pub fn take_states(args: &mut Vec<String>) -> Result<Option<Vec<String>>, String> {
    const STATES: &[&str] = &["working", "blocked", "done", "idle", "unknown", "open", "detached", "closing", "ended"];
    let Some(i) = args.iter().position(|a| a == "--state") else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err("--state needs a value".into());
    }
    let mut taken: Vec<String> = args.drain(i..=i + 1).skip(1).collect();
    while i < args.len() && STATES.contains(&args[i].trim_end_matches(',')) {
        taken.push(args.remove(i));
    }
    let states: Vec<String> = taken.iter().flat_map(|t| t.split(',')).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if let Some(bad) = states.iter().find(|s| !STATES.contains(&s.as_str())) {
        return Err(format!("not a state: {bad} (use {})", STATES.join(", ")));
    }
    Ok(Some(states))
}

/// "90", "90s", "10m", "2h" → a duration.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len()));
    let n: f64 = num.parse().map_err(|_| format!("not a duration: {s}"))?;
    let secs = match unit {
        "" | "s" => n,
        "ms" => n / 1000.0,
        "m" => n * 60.0,
        "h" => n * 3600.0,
        _ => return Err(format!("not a duration: {s} (use 30s, 10m or 2h)")),
    };
    Ok(Duration::from_secs_f64(secs))
}

/// A session by number or by name. A name two sessions share is refused
/// rather than guessed.
pub fn resolve(sessions: &[Value], which: &str) -> Result<u32, String> {
    if let Ok(id) = which.parse::<u32>() {
        if sessions.iter().any(|s| s["id"].as_u64() == Some(id as u64)) {
            return Ok(id);
        }
    }
    let named: Vec<u32> = sessions.iter().filter(|s| s["name"].as_str() == Some(which)).filter_map(|s| s["id"].as_u64().map(|i| i as u32)).collect();
    match named.as_slice() {
        [id] => Ok(*id),
        [] => Err(format!("no session {which}")),
        _ => Err(format!("{} sessions are called {which}; use its number", named.len())),
    }
}

// ── what a session is doing, in a word ─────────────────────────────────

/// The agent's state when one reports, else the session's own: open (a
/// window has it), detached, closing (in its grace window), ended.
pub fn state_word(s: &Value) -> String {
    if let Some(a) = s.get("agent").and_then(|a| a.get("state")).and_then(Value::as_str) {
        return a.to_string();
    }
    if s["expires_ms"].as_u64().is_some() {
        "closing".into()
    } else if s["alive"].as_bool() == Some(false) {
        "ended".into()
    } else if s["attached"].as_bool() == Some(true) {
        "open".into()
    } else {
        "detached".into()
    }
}

/// `ls` as a table: what a person reads at a prompt.
pub fn table(sessions: &[Value]) -> String {
    let leaf = |p: &str| p.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(p).to_string();
    let rows: Vec<[String; 6]> = sessions
        .iter()
        .map(|s| {
            [
                s["id"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
                s["name"].as_str().unwrap_or("").to_string(),
                state_word(s),
                s.get("agent").and_then(|a| a["agent"].as_str()).unwrap_or("").to_string(),
                leaf(s["cwd"].as_str().unwrap_or("")),
                s["running"].as_array().map(|r| r.iter().filter_map(|x| x.as_str()).map(|x| x.trim_end_matches(".exe")).collect::<Vec<_>>().join(",")).unwrap_or_default(),
            ]
        })
        .collect();
    let head = ["ID", "NAME", "STATE", "AGENT", "FOLDER", "RUNNING"];
    let mut w = head.map(|h| h.chars().count());
    for r in &rows {
        for (i, c) in r.iter().enumerate() {
            w[i] = w[i].max(c.chars().count());
        }
    }
    let line = |cells: [&str; 6]| {
        let mut out = String::new();
        for (i, c) in cells.iter().enumerate() {
            if i == 5 {
                out.push_str(c);
            } else {
                out.push_str(&format!("{c:<width$}  ", width = w[i]));
            }
        }
        out.trim_end().to_string()
    };
    let mut out = line(head);
    for r in &rows {
        out.push('\n');
        out.push_str(&line([&r[0], &r[1], &r[2], &r[3], &r[4], &r[5]]));
    }
    out
}

// ── read: output as text ───────────────────────────────────────────────

/// Play `bytes` into a screen `cols` x `rows` and give back what a person
/// would see, as text: the last `lines` lines of scrollback and screen, or
/// with a full-screen program up, its screen.
pub fn render(bytes: &[u8], cols: u16, rows: u16, lines: Option<usize>) -> String {
    let mut p = vt100::Parser::new(rows.max(1), cols.max(1), 10_000);
    p.process(bytes);
    let alt = p.screen().alternate_screen();
    let mut all: Vec<String> = Vec::new();
    if !alt {
        // Scrollback, oldest first: scrolled back k lines, the top row of
        // the view is the line k above the screen.
        p.screen_mut().set_scrollback(usize::MAX);
        let back = p.screen().scrollback();
        for k in (1..=back).rev() {
            p.screen_mut().set_scrollback(k);
            all.push(p.screen().rows(0, cols).next().unwrap_or_default());
        }
        p.screen_mut().set_scrollback(0);
    }
    let screen: Vec<String> = p.screen().rows(0, cols).collect();
    // Without --lines: the screen, as it looks, and nothing above it.
    let n = lines.unwrap_or(0);
    let mut all: Vec<String> = if lines.is_some() { all.into_iter().chain(screen).collect() } else { screen };
    all = all.into_iter().map(|l| l.trim_end().to_string()).collect();
    while all.last().is_some_and(|l| l.is_empty()) {
        all.pop();
    }
    let from = if lines.is_some() { all.len().saturating_sub(n) } else { 0 };
    // A screen's blank top rows (a cleared screen, a short session) are
    // not output either.
    let from = (from..all.len()).find(|i| !all[*i].is_empty() || lines.is_some()).unwrap_or(all.len());
    all[from..].join("\n")
}

/// A session's output so far: the scrollback and the screen a full-screen
/// program holds now (`observe`'s first event), or a cold one's record.
fn output_of(s: &Value, id: u32, can: &[String]) -> Result<String, String> {
    if s["alive"].as_bool() == Some(false) {
        let v = request(json!({"cmd": "peek", "id": id}))?;
        return Ok(v["data"].as_str().unwrap_or_default().to_string());
    }
    needs(can, "observe")?;
    let mut c = connect()?;
    send_line(&mut c, &json!({"cmd": "observe", "id": id}))?;
    let ok = read_line(&mut c)?;
    if ok.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(ok["error"].as_str().unwrap_or("cannot read that session").to_string());
    }
    let first = read_line(&mut c)?;
    Ok(first["data"].as_str().unwrap_or_default().to_string())
}

// ── wait ───────────────────────────────────────────────────────────────

/// What `wait` makes of an event for the session it waits on: Some(code)
/// to stop with, None to keep waiting.
pub fn wait_event(ev: &Value, id: u32, want: &[String]) -> Option<i32> {
    if ev["id"].as_u64() != Some(id as u64) {
        return None;
    }
    match ev["ev"].as_str() {
        // Ended, or closed into its undo window: either way nothing in it
        // is going to reach the state waited for.
        Some("gone") | Some("closing") => Some(3),
        Some("agent") => {
            let st = ev["agent"]["state"].as_str()?;
            want.iter().any(|w| w == st).then_some(0)
        }
        _ => None,
    }
}

fn wait(id: u32, want: &[String], timeout: Option<Duration>, out: &mut dyn Write) -> Result<i32, String> {
    // Subscribed before looking, so a change between the two is not lost.
    let mut c = connect()?;
    send_line(&mut c, &json!({"cmd": "subscribe"}))?;
    let ok = read_line(&mut c)?;
    if ok.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err("the daemon would not subscribe".into());
    }
    let (sessions, _) = list()?;
    let Some(s) = sessions.iter().find(|s| s["id"].as_u64() == Some(id as u64)) else {
        return Ok(3);
    };
    if s["alive"].as_bool() == Some(false) || s["expires_ms"].as_u64().is_some() {
        return Ok(3);
    }
    let now = state_word(s);
    if want.iter().any(|w| *w == now) {
        let _ = writeln!(out, "{now}");
        return Ok(0);
    }
    let until = timeout.map(|t| Instant::now() + t);
    loop {
        let left = match until {
            Some(u) => match u.checked_duration_since(Instant::now()) {
                Some(d) if !d.is_zero() => Some(d),
                _ => return Ok(2),
            },
            None => None,
        };
        c.get_ref().set_read_timeout(left).map_err(|e| e.to_string())?;
        let ev = match read_line(&mut c) {
            Ok(v) => v,
            Err(e) if e.contains("timed out") || e.contains("os error 10060") || e.contains("WouldBlock") => return Ok(2),
            Err(e) => return Err(e),
        };
        if let Some(code) = wait_event(&ev, id, want) {
            if code == 0 {
                let _ = writeln!(out, "{}", ev["agent"]["state"].as_str().unwrap_or(""));
            }
            return Ok(code);
        }
    }
}

/// The process that started `pid`, if it can be told.
fn parent_pid(pid: u32) -> Option<u32> {
    gterminal_core::agent::process_table().into_iter().find(|(p, _)| *p == pid).map(|(_, parent)| parent)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ── the commands ───────────────────────────────────────────────────────

fn run(args: &[String], out: &mut dyn Write) -> Result<i32, String> {
    let mut args: Vec<String> = args.to_vec();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        let _ = writeln!(out, "{USAGE}");
        return Ok(if args.is_empty() { 1 } else { 0 });
    }
    let cmd = args.remove(0);
    let w = |out: &mut dyn Write, s: &str| writeln!(out, "{s}").map_err(|e| e.to_string());
    match cmd.as_str() {
        "ls" | "list" => {
            let json = take_flag(&mut args, "--json");
            let (sessions, _) = list()?;
            if json {
                w(out, &serde_json::to_string_pretty(&sessions).unwrap_or_default())?;
            } else {
                w(out, &table(&sessions))?;
            }
            Ok(0)
        }
        "new" => {
            let (cwd, name, shell, command) = new_args(args)?;
            let (_, can) = list()?;
            if name.is_some() {
                needs(&can, "name")?;
            }
            let cwd = cwd.map(|d| std::fs::canonicalize(&d).map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_string()).unwrap_or(d));
            let v = request(json!({"cmd": "create", "cols": 120, "rows": 30, "shell": shell, "cwd": cwd, "command": command, "headless": true}))?;
            let id = v["id"].as_u64().ok_or("the daemon did not say which session it made")? as u32;
            if let Some(n) = name {
                request(json!({"cmd": "name", "id": id, "name": n}))?;
            }
            w(out, &id.to_string())?;
            Ok(0)
        }
        "send" => {
            let enter = take_flag(&mut args, "--enter");
            let (which, text) = send_args(args)?;
            let (sessions, can) = list()?;
            needs(&can, "send")?;
            let id = resolve(&sessions, &which)?;
            let data = if enter { format!("{text}\r") } else { text };
            request(json!({"cmd": "send", "id": id, "data": data}))?;
            Ok(0)
        }
        "read" => {
            let lines = take_opt(&mut args, "--lines")?.map(|n| n.parse::<usize>().map_err(|_| format!("--lines wants a number, not {n}"))).transpose()?;
            let [which] = <[String; 1]>::try_from(args).map_err(|_| "read <id> [--lines N]".to_string())?;
            let (sessions, can) = list()?;
            let id = resolve(&sessions, &which)?;
            let s = sessions.iter().find(|s| s["id"].as_u64() == Some(id as u64)).cloned().unwrap_or_default();
            let raw = output_of(&s, id, &can)?;
            let cols = s["cols"].as_u64().filter(|c| *c > 0).unwrap_or(120) as u16;
            let rows = s["rows"].as_u64().filter(|r| *r > 0).unwrap_or(30) as u16;
            w(out, &render(raw.as_bytes(), cols, rows, lines))?;
            Ok(0)
        }
        "wait" => {
            let want: Vec<String> = take_states(&mut args)?.unwrap_or_else(|| vec!["blocked".into(), "done".into()]);
            let timeout = take_opt(&mut args, "--timeout")?.map(|t| parse_duration(&t)).transpose()?;
            let [which] = <[String; 1]>::try_from(args).map_err(|_| "wait <id> [--state blocked,done] [--timeout 10m]".to_string())?;
            let (sessions, can) = list()?;
            needs(&can, "subscribe")?;
            let id = match resolve(&sessions, &which) {
                Ok(id) => id,
                Err(_) => return Ok(3),
            };
            wait(id, &want, timeout, out)
        }
        "report" => {
            let state = take_opt(&mut args, "--state")?.ok_or("report --state <working|blocked|done|idle|none>")?;
            let agent = take_opt(&mut args, "--agent")?.unwrap_or_else(|| "script".into());
            let message = take_opt(&mut args, "--message")?;
            let id = match take_opt(&mut args, "--id")? {
                Some(i) => i,
                None => std::env::var("GTERMINAL_SESSION").map_err(|_| "not in a GTerminal session (no GTERMINAL_SESSION); pass --id".to_string())?,
            };
            let id: u32 = id.parse().map_err(|_| format!("not a session number: {id}"))?;
            // The daemon clears the state when the agent's process ends,
            // and finds that process from the pid given: the reporter's
            // ancestor whose parent is the shell. This program's own pid
            // would make that this program, which ends a moment from now -
            // so its parent's: a script calling it is the agent and is
            // watched; called from the prompt, its parent is the shell
            // itself, nothing is watched, and the state stays until the
            // next report.
            let pid = parent_pid(std::process::id());
            request(json!({"cmd": "report", "id": id, "agent": agent, "state": state, "message": message, "pid": pid}))?;
            Ok(0)
        }
        "name" => {
            let (sessions, can) = list()?;
            needs(&can, "name")?;
            let which = args.first().cloned().ok_or("name <id> [<name>]")?;
            let id = resolve(&sessions, &which)?;
            let name = args.get(1).cloned();
            request(json!({"cmd": "name", "id": id, "name": name}))?;
            Ok(0)
        }
        "kill" => {
            // As the window's close: into the undo window first, where it
            // can be restored; a second kill, or --now, ends it.
            let now = take_flag(&mut args, "--now");
            let [which] = <[String; 1]>::try_from(args).map_err(|_| "kill <id> [--now]".to_string())?;
            let (sessions, _) = list()?;
            let id = resolve(&sessions, &which)?;
            request(json!({"cmd": "kill", "id": id}))?;
            let after = list()?.0;
            let left = after.iter().find(|s| s["id"].as_u64() == Some(id as u64));
            if now && left.is_some() {
                request(json!({"cmd": "kill", "id": id}))?;
            } else if let Some(until) = left.and_then(|s| s["expires_ms"].as_u64()) {
                let mins = until.saturating_sub(now_ms()).div_ceil(60_000);
                w(out, &format!("closed; it can be reopened from the sidebar for {mins} min (kill it again, or --now, to end it at once)"))?;
            }
            Ok(0)
        }
        "task" => task(args, out),
        other => Err(format!("no command {other}\n\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("10m").unwrap(), Duration::from_secs(600));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("250ms").unwrap(), Duration::from_millis(250));
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("10d").is_err());
    }

    fn s(id: u32, name: Option<&str>) -> Value {
        json!({"id": id, "name": name, "alive": true, "attached": true, "cwd": "C:\\src\\repo", "running": ["claude.exe"]})
    }

    #[test]
    fn sessions_by_number_or_name() {
        let all = [s(1, Some("api")), s(2, None), s(3, Some("web")), s(4, Some("web"))];
        assert_eq!(resolve(&all, "2"), Ok(2));
        assert_eq!(resolve(&all, "api"), Ok(1));
        assert!(resolve(&all, "9").is_err(), "no such number");
        assert!(resolve(&all, "web").unwrap_err().contains("2 sessions"), "a shared name is not guessed");
    }

    #[test]
    fn states_in_a_word() {
        assert_eq!(state_word(&json!({"alive": true, "attached": true, "agent": {"state": "blocked"}})), "blocked");
        assert_eq!(state_word(&json!({"alive": true, "attached": true})), "open");
        assert_eq!(state_word(&json!({"alive": true, "attached": false})), "detached");
        assert_eq!(state_word(&json!({"alive": false})), "ended");
        assert_eq!(state_word(&json!({"alive": true, "expires_ms": 5})), "closing");
    }

    #[test]
    fn the_table() {
        let mut a = s(12, Some("api"));
        a["agent"] = json!({"agent": "claude", "state": "done"});
        let t = table(&[a, s(3, None)]);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], "ID  NAME  STATE  AGENT   FOLDER  RUNNING");
        assert_eq!(lines[1], "12  api   done   claude  repo    claude");
        assert_eq!(lines[2], "3         open           repo    claude");
    }

    #[test]
    fn read_is_text_without_escapes() {
        let out = b"\x1b[32mgreen\x1b[0m line one\r\nline \x1b[1mtwo\x1b[0m\r\n";
        assert_eq!(render(out, 40, 5, None), "green line one\nline two");
        assert_eq!(render(out, 40, 5, Some(1)), "line two");
    }

    #[test]
    fn read_reaches_into_scrollback() {
        let out: String = (1..=12).map(|i| format!("line {i}\r\n")).collect();
        // A screen of four rows: --lines 10 is mostly scrollback.
        let got = render(out.as_bytes(), 20, 4, Some(10));
        assert_eq!(got, (3..=12).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
        // Without --lines, a screenful.
        assert_eq!(render(out.as_bytes(), 20, 4, None), "line 10\nline 11\nline 12");
    }

    #[test]
    fn read_shows_a_full_screen_program_as_it_looks() {
        // Scrollback, then a full-screen program drawing at fixed places.
        let mut out = b"$ claude\r\n".to_vec();
        out.extend_from_slice(b"\x1b[?1049h\x1b[2J\x1b[1;1H> Do you want to proceed?\x1b[3;3H1. Yes\x1b[4;3H2. No");
        assert_eq!(render(&out, 40, 6, None), "> Do you want to proceed?\n\n  1. Yes\n  2. No");
    }

    #[test]
    fn wait_stops_on_the_right_event() {
        let want = vec!["blocked".to_string(), "done".to_string()];
        assert_eq!(wait_event(&json!({"ev": "agent", "id": 4, "agent": {"state": "blocked"}}), 4, &want), Some(0));
        assert_eq!(wait_event(&json!({"ev": "agent", "id": 4, "agent": {"state": "working"}}), 4, &want), None);
        assert_eq!(wait_event(&json!({"ev": "agent", "id": 5, "agent": {"state": "done"}}), 4, &want), None, "another session");
        assert_eq!(wait_event(&json!({"ev": "agent", "id": 4, "agent": null}), 4, &want), None, "the agent went");
        assert_eq!(wait_event(&json!({"ev": "gone", "id": 4}), 4, &want), Some(3));
        assert_eq!(wait_event(&json!({"ev": "name", "id": 4, "name": "x"}), 4, &want), None);
    }

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn send_takes_its_text_in_one_word_or_several() {
        assert_eq!(send_args(v(&["3", "echo hi"])).unwrap(), ("3".to_string(), "echo hi".to_string()));
        assert_eq!(send_args(v(&["build", "echo", "hi", "there"])).unwrap(), ("build".to_string(), "echo hi there".to_string()));
        assert!(send_args(v(&["3"])).is_err(), "no text");
        assert!(send_args(v(&[])).is_err());
    }

    #[test]
    fn task_new_takes_its_options_and_prompt() {
        let r = task_args(v(&["--name", "fix login", "--cwd", "C:\\r", "--agent", "codex", "--base", "dev", "--setup", "npm ci", "--", "fix", "the --redirect"])).unwrap();
        assert_eq!((r.name.as_str(), r.dir.as_str(), r.agent.as_str(), r.base.as_deref(), r.setup.as_deref(), r.prompt.as_str(), r.copy_env), ("fix login", "C:\\r", "codex", Some("dev"), Some("npm ci"), "fix the --redirect", true));
        // The defaults: here, Claude, the .env files copied.
        let r = task_args(v(&["--name", "x", "add", "tests"])).unwrap();
        assert_eq!((r.dir.as_str(), r.agent.as_str(), r.prompt.as_str(), r.base, r.setup), (".", "claude", "add tests", None, None));
        assert!(!task_args(v(&["--name", "x", "--no-env"])).unwrap().copy_env);
        assert!(task_args(v(&["add", "tests"])).is_err(), "a task needs a name");
        assert!(task_args(v(&["--name", "x", "--agent", "gpt"])).is_err(), "only agents core knows");
        assert_eq!(task_args(v(&["--name", "x", "--prompt", "fix it"])).unwrap().prompt, "fix it");
        assert!(task_args(v(&["--name", "x", "--promt", "y"])).is_err(), "a misspelt option is not a prompt");
    }

    #[test]
    fn new_takes_its_command_with_or_without_the_dashes() {
        let want = (Some("C:\\r".to_string()), Some("api".to_string()), None, Some("claude \"fix it\"".to_string()));
        assert_eq!(new_args(v(&["--cwd", "C:\\r", "--name", "api", "--", "claude", "fix it"])).unwrap(), want);
        // PowerShell took the `--` away.
        assert_eq!(new_args(v(&["--cwd", "C:\\r", "--name", "api", "claude", "fix it"])).unwrap(), want);
        // After `--`, an option-looking word is the command's.
        assert_eq!(new_args(v(&["--", "git", "--version"])).unwrap().3, Some("git --version".into()));
        assert_eq!(new_args(v(&["--cwd", "x"])).unwrap().3, None);
        assert!(new_args(v(&["--cdw", "x"])).is_err(), "a misspelt option is not a command");
        // One word is the whole line, as typed: quoted, it would be a
        // program called "git log -3".
        assert_eq!(new_args(v(&["git log -3"])).unwrap().3, Some("git log -3".into()));
        assert_eq!(new_args(v(&["--", "echo", ""])).unwrap().3, Some("echo \"\"".into()));
    }

    #[test]
    fn states_however_the_shell_passes_them() {
        let mut a = v(&["4", "--state", "blocked,done", "--timeout", "1s"]);
        assert_eq!(take_states(&mut a).unwrap(), Some(v(&["blocked", "done"])));
        assert_eq!(a, v(&["4", "--timeout", "1s"]));
        // PowerShell: an unquoted blocked,done is two arguments.
        let mut a = v(&["build", "--state", "blocked", "done", "--timeout", "1s"]);
        assert_eq!(take_states(&mut a).unwrap(), Some(v(&["blocked", "done"])));
        assert_eq!(a, v(&["build", "--timeout", "1s"]));
        assert!(take_states(&mut v(&["--state", "finished"])).is_err());
        assert_eq!(take_states(&mut v(&["4"])).unwrap(), None);
    }

    #[test]
    fn closing_ends_a_wait() {
        assert_eq!(wait_event(&json!({"ev": "closing", "id": 4}), 4, &["done".to_string()]), Some(3));
    }

    #[test]
    fn arguments() {
        let mut a: Vec<String> = ["x", "--cwd", "C:\\r", "--enter", "y"].map(String::from).to_vec();
        assert_eq!(take_opt(&mut a, "--cwd").unwrap(), Some("C:\\r".into()));
        assert!(take_flag(&mut a, "--enter"));
        assert_eq!(a, vec!["x", "y"]);
        assert!(take_opt(&mut vec!["--cwd".to_string()], "--cwd").is_err());
    }
}
