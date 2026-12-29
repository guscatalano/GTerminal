//! gterminal-report: what every agent's hook runs to say what it is doing
//! (docs/agent-status.md).
//!
//!   gterminal-report --agent claude          the hook's JSON on stdin
//!   gterminal-report --agent NAME --state S [--conversation C] [--message M]
//!
//! It must never slow or fail the agent. So it exits 0, always, and within
//! BUDGET however far it got: no daemon, a payload it does not understand,
//! a daemon that does not answer - all of those end the same way, quietly.
//! Outside a GTerminal session (no GTERMINAL_SESSION) it does nothing.
//!
//! GTERMINAL_REPORT_LOG=<file> appends what it did, for finding out why a
//! badge did not change.

use gterminal_core::agent::AgentState;
use gterminal_core::hooks;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read as _, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(200);
const MAX_PAYLOAD: u64 = 1 << 20;

static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// A step and when it happened, for the log: when the budget runs out, the
/// last step logged is where the time went.
fn step(what: &str) {
    let ms = STARTED.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
    log(&format!("{ms:>4}ms   {what}"));
}

fn main() {
    let started = *STARTED.get_or_init(Instant::now);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run());
    });
    let outcome = match rx.recv_timeout(BUDGET) {
        Ok(Ok(what)) => what,
        Ok(Err(e)) => format!("failed: {e}"),
        Err(_) => "out of time".to_string(),
    };
    log(&format!("{:>4}ms {outcome}", started.elapsed().as_millis()));
    std::process::exit(0);
}

fn run() -> Result<String, String> {
    let Some(session) = std::env::var("GTERMINAL_SESSION").ok().and_then(|s| s.trim().parse::<u32>().ok()) else {
        return Ok("not in a GTerminal session".into());
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let agent = arg("--agent").ok_or("no --agent")?;

    let (state, conversation, message) = match arg("--state") {
        Some(st) => {
            let state: AgentState = serde_json::from_value(Value::String(st.clone())).map_err(|_| format!("unknown state {st}"))?;
            (state, arg("--conversation"), arg("--message"))
        }
        None => {
            let table = hooks::for_agent(&agent).ok_or(format!("no event table for {agent}"))?;
            // The payload is one JSON object: read that, not to the end of
            // input. Not every host closes the pipe after writing - Windows
            // PowerShell 5.1 piping to a program keeps it open - and waiting
            // for an end that never comes is the whole budget gone.
            let input = BufReader::new(hooks::without_bom(std::io::stdin().take(MAX_PAYLOAD)).map_err(|e| e.to_string())?);            let v: Value = serde_json::Deserializer::from_reader(input)
                .into_iter::<Value>()
                .next()
                .ok_or("no payload")?
                .map_err(|e| format!("payload: {e}"))?;
            step("read the payload");            match table(&v) {
                Some(r) => (r.state, r.conversation, r.message),
                None => return Ok(format!("{}: nothing to say", v["hook_event_name"].as_str().unwrap_or("?"))),
            }
        }
    };

    let dir = std::env::var_os("GTERMINAL_DIR").map(PathBuf::from).unwrap_or_else(gterminal_core::mux::state_dir);
    let reply = send(
        &dir,
        json!({
            "cmd": "report",
            "id": session,
            "agent": agent,
            "state": state,
            "conversation": conversation,
            "message": message,
            // The daemon walks up from here to the agent's process.
            "pid": std::process::id(),
        }),
    )?;
    Ok(format!("session {session} {state:?}: {reply}"))
}

/// One request to the daemon whose state folder is `dir`, and its reply.
fn send(dir: &Path, mut req: Value) -> Result<String, String> {
    let port: u16 = std::fs::read_to_string(dir.join("daemon.port"))
        .map_err(|_| "no daemon")?
        .trim()
        .parse()
        .map_err(|_| "bad port file")?;
    let token = std::fs::read_to_string(dir.join("daemon.token")).unwrap_or_default();
    req["token"] = Value::String(token.trim().to_string());
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(100)).map_err(|e| e.to_string())?;
    step("connected");
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(Duration::from_millis(150))).ok();
    writeln!(stream, "{req}").map_err(|e| e.to_string())?;
    step("sent");
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(line.trim().to_string())
}

fn log(line: &str) {
    if let Some(path) = std::env::var_os("GTERMINAL_REPORT_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}
