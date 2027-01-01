mod claude_usage;
// The daemon lives in crates/gterminal-core, shared with the GPUI client.
pub(crate) use gterminal_core::mux;
mod nowplaying;
mod remote;
mod stats;
mod update;
mod weather;

use mux::Request;
use serde_json::Value;
use std::collections::HashMap;
use std::io::BufRead;
use std::io::BufReader;
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Clone, serde::Serialize)]
struct PtyOutput {
    id: u32,
    data: String,
}

#[derive(Clone, serde::Serialize)]
struct PtyExit {
    id: u32,
}

#[derive(Clone, serde::Serialize)]
struct PtyAgent {
    id: u32,
    /// The daemon's AgentInfo, or null when the agent has gone.
    agent: Value,
}

/// Write halves of the attach connections for sessions shown in this window.
#[derive(Clone, Default)]
struct PtyManager {
    attached: Arc<Mutex<HashMap<u32, TcpStream>>>,
    /// Which window each session is open in.
    ///
    /// The attach connections belong to the process, not to a window, so
    /// closing a window used to leave its sessions attached for as long
    /// as the app ran: the daemon believed they were in use, and no other
    /// window would adopt one, because adopting a session someone else
    /// has open is exactly what must not happen. They were stranded.
    owners: Arc<Mutex<HashMap<u32, String>>>,
}

fn attach_internal(app: &AppHandle, state: &PtyManager, id: u32, owner: Option<&str>) -> Result<(), String> {
    if let Some(owner) = owner {
        state.owners.lock().unwrap().insert(id, owner.to_string());
    }
    let mut stream = mux::client::ensure()?;
    // First line of this connection, so it carries the token.
    mux::write_line(&mut stream, &mux::with_token(&Request::Attach { id }))
        .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("attach failed")
            .to_string());
    }
    state.attached.lock().unwrap().insert(id, stream);

    let app = app.clone();
    let attached = state.attached.clone();
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                        continue;
                    };
                    match v.get("ev").and_then(Value::as_str) {
                        Some("data") => {
                            let data = v
                                .get("data")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let _ = app.emit("pty-output", PtyOutput { id, data });
                        }
                        Some("exit") => {
                            attached.lock().unwrap().remove(&id);
                            let _ = app.emit("pty-exit", PtyExit { id });
                            return;
                        }
                        // What the session's agent is doing (docs/agent-status.md),
                        // pushed by the daemon when it changes.
                        Some("agent") => {
                            let agent = v.get("agent").cloned().unwrap_or(Value::Null);
                            let _ = app.emit("pty-agent", PtyAgent { id, agent });
                        }
                        // Another window took this session. It is alive
                        // and well somewhere else, so this is not an
                        // exit: the tab goes, the session does not.
                        Some("taken") => {
                            attached.lock().unwrap().remove(&id);
                            let _ = app.emit("pty-taken", PtyExit { id });
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }
        // Connection dropped without an exit event (daemon died, or we
        // detached — in which case the map entry is already gone).
        if attached.lock().unwrap().remove(&id).is_some() {
            let _ = app.emit("pty-exit", PtyExit { id });
        }
    });
    Ok(())
}

fn send_to(state: &PtyManager, id: u32, req: Request) -> Result<(), String> {
    let mut map = state.attached.lock().unwrap();
    let stream = map.get_mut(&id).ok_or("no such session")?;
    mux::write_line(stream, &serde_json::to_value(req).unwrap()).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn list_sessions() -> Result<Vec<mux::SessionInfo>, String> {
    // Without a daemon there are no sessions to list — unless checkpointed
    // sessions exist on disk (e.g. after a reboot), in which case a daemon
    // must be started to offer them for resurrection.
    let stream = match mux::client::connect() {
        Ok(s) => s,
        Err(_) if mux::client::has_persisted_sessions() => mux::client::ensure()?,
        Err(_) => return Ok(vec![]),
    };
    let v = mux::client::request(stream, &Request::List)?;
    serde_json::from_value(v.get("sessions").cloned().unwrap_or_default())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn create_session(
    app: AppHandle,
    window: tauri::Window,
    state: State<PtyManager>,
    cols: u16,
    rows: u16,
    shell: Option<String>,
    cwd: Option<String>,
    command: Option<String>,
) -> Result<u32, String> {
    let v = mux::client::control(&Request::Create { cols, rows, shell, cwd, command, headless: false })?;
    let id = v.get("id").and_then(Value::as_u64).ok_or("bad response")? as u32;
    attach_internal(&app, &state, id, Some(window.label()))?;
    Ok(id)
}

#[tauri::command]
fn attach_session(
    app: AppHandle,
    window: tauri::Window,
    state: State<PtyManager>,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    attach_internal(&app, &state, id, Some(window.label()))?;
    send_to(&state, id, Request::Resize { cols, rows })
}

/// Open a second window running as administrator.
///
/// A separate window, and deliberately not an elevated tab in this one.
/// An elevated shell needs an elevated process to create its pty, so the
/// tab's session would have to live in an elevated daemon - and this
/// window would drive it over a localhost socket that has no
/// authentication of any kind. Anything else running on the machine could
/// connect to it and run commands as administrator. Windows Terminal
/// reached the same conclusion and ships elevated profiles that open
/// their own window.
///
/// So: the same binary, launched again through UAC, into its own channel.
/// That last part is required rather than tidy - sharing a state
/// directory means sharing a port file, and the second daemon to write it
/// leaves the first unreachable with live shells inside it.
///
/// The settings come across on the way, because a window that is already
/// harder to trust should not also be one you do not recognise.
#[tauri::command(async)]
fn open_elevated_window(cwd: Option<String>, replay: Option<String>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = mux::state_dir_for(mux::ELEVATED_CHANNEL);
    let _ = std::fs::create_dir_all(&target);
    let config = target.join("config.json");
    if !config.exists() {
        let mine = mux::state_dir_path().join("config.json");
        if mine.exists() {
            let _ = std::fs::copy(&mine, &config);
        }
    }
    // What can be carried across, which is less than it sounds and more
    // than nothing.
    //
    // The process cannot come: a medium-integrity shell does not become
    // an elevated one, and nothing about Windows would let it. What
    // survives is where it was and what it printed - a directory and a
    // recording - plus PSReadLine's history, which needs no help because
    // it is the same user's file either way.
    //
    // Not the last command, deliberately. Seeding text into an elevated
    // prompt on behalf of a process that is not elevated is the shape of
    // the thing this whole design avoids, and "it was only typed, not
    // run" stops being true the moment somebody presses Enter out of
    // habit.
    if cwd.is_some() || replay.is_some() {
        let handoff = serde_json::json!({
            "cwd": cwd,
            "replay": replay,
            "at_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        });
        let _ = std::fs::write(
            target.join("handoff.json"),
            serde_json::to_string(&handoff).unwrap_or_default(),
        );
    }
    elevate(&exe, &format!("--channel {}", mux::ELEVATED_CHANNEL))
}

/// Whatever the window that asked for this one left behind, once.
///
/// Read and deleted in the same breath: a handoff is for the launch it
/// belongs to, and one left lying about would reappear as somebody's
/// scrollback the next time an elevated window opened for any reason.
///
/// Stale ones are dropped rather than shown. The file is written by a
/// process that is not elevated, so the only things taken from it are a
/// directory to start in and text to print - never anything to run.
#[tauri::command(async)]
fn take_handoff() -> Option<serde_json::Value> {
    let path = mux::state_dir_path().join("handoff.json");
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let at = value.get("at_ms").and_then(|v| v.as_u64()).unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    // Five minutes is longer than a UAC prompt and shorter than a habit.
    if now.saturating_sub(at) > 5 * 60 * 1000 {
        return None;
    }
    Some(value)
}

/// Whether WSL has a distro to launch, so the UI can offer the "WSL" shell
/// only where it would work. `wsl.exe --list --quiet` prints the installed
/// distro names as UTF-16LE, one per line, and nothing on stdout when there
/// are none (the "no installed distributions" notice goes to stderr and the
/// exit code is non-zero). So a successful run with a name on stdout is the
/// signal; anything else - no wsl.exe, feature off, no distro - is "no".
fn wsl_list_has_distro(status_ok: bool, stdout: &[u8]) -> bool {
    if !status_ok {
        return false;
    }
    let units: Vec<u16> = stdout
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units).chars().any(|c| c.is_alphanumeric())
}

#[cfg(windows)]
#[tauri::command(async)]
fn wsl_available() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match std::process::Command::new("wsl.exe")
        .args(["--list", "--quiet"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => wsl_list_has_distro(o.status.success(), &o.stdout),
        Err(_) => false,
    }
}

#[cfg(not(windows))]
#[tauri::command(async)]
fn wsl_available() -> bool {
    false
}

#[cfg(test)]
mod wsl_available_tests {
    use super::wsl_list_has_distro;

    fn utf16le(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    #[test]
    fn a_listed_distro_is_available() {
        assert!(wsl_list_has_distro(true, &utf16le("Ubuntu\r\n")));
        assert!(wsl_list_has_distro(true, &utf16le("Ubuntu\r\ndebian\r\n")));
    }

    #[test]
    fn no_distro_is_not_available() {
        // --list exits non-zero and prints to stderr when there are none.
        assert!(!wsl_list_has_distro(false, &utf16le("anything on stderr")));
        // Success but empty stdout: the feature is there, no distro.
        assert!(!wsl_list_has_distro(true, &utf16le("\r\n")));
        assert!(!wsl_list_has_distro(true, &[]));
        // An odd trailing byte must not panic the UTF-16 decode.
        assert!(!wsl_list_has_distro(true, &[0x0d]));
    }
}

#[cfg(windows)]
fn elevate(exe: &std::path::Path, args: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let params = wide(args);
    // ShellExecuteW is what "Run as administrator" is: the shell asks the
    // elevation service, which prompts and starts the process. It cannot
    // pass handles or an environment, which is exactly why an elevated
    // *tab* is not on the table - a pseudoconsole cannot be handed across
    // that boundary.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL as i32,
        )
    };
    // Anything at or below 32 is an error code rather than a handle, and
    // 5 is the one that matters: the prompt was declined, which is a
    // choice and not a fault.
    let code = rc as isize;
    if code > 32 {
        Ok(())
    } else if code == 5 {
        Err("elevation was declined".into())
    } else {
        Err(format!("could not start an elevated window (code {code})"))
    }
}

#[cfg(not(windows))]
fn elevate(_exe: &std::path::Path, _args: &str) -> Result<(), String> {
    Err("elevation is a Windows idea".into())
}

/// Open the logs folder without going through the opener plugin.
///
/// The plugin is the first choice and usually works. This is the fallback
/// for when it does not, because "the button does nothing" has now been
/// reported twice and the cost of being wrong again is that someone
/// cannot find the file they were asked to send. Spawning the file
/// manager needs no permission of its own and no path scope.
#[tauri::command(async)]
fn open_logs_folder() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let dir = logs_path();
    std::process::Command::new("explorer.exe")
        .arg(&dir)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| format!("{e}"))?;
    Ok(dir)
}

/// Open a folder in Explorer.
///
/// The terminal's own working directory, from its right-click menu: the
/// thing you want after `cd`-ing somewhere three levels deep is that
/// folder in a window, and the alternative is retyping the path.
///
/// Spawned the same way the logs button ended up being spawned, for the
/// same reason - the opener plugin does nothing often enough that "the
/// button did nothing" has been reported twice.
#[tauri::command(async)]
fn open_folder(path: String) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    // A directory that exists, and nothing else. The path arrives from the
    // window, which got it from the shell's reported cwd - but this command
    // starts a process, so it checks rather than assumes.
    let p = std::path::Path::new(&path);
    if !p.is_dir() {
        return Err(format!("{path} is not a folder"));
    }
    std::process::Command::new("explorer.exe")
        .arg(p)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| format!("{e}"))?;
    Ok(path)
}

/// Open a file at a line, with whatever the settings say opens files.
///
/// The program and its arguments arrive already split - see `editorArgv`
/// in src/filelinks.ts - and are spawned directly rather than through a
/// shell. A path with a space in it is anything under "Program Files",
/// and handing the line to cmd would make quoting the user's problem at
/// exactly the moment they clicked one.
///
/// The file is checked first. The pattern that produced it is a guess
/// about text on a screen, and a guess that turns into "your editor
/// opened an empty buffer called `warning.rs`" is worse than one that
/// says it could not find the file.
#[tauri::command(async)]
fn open_at_line(program: String, args: Vec<String>, check: String) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    if !check.is_empty() && !std::path::Path::new(&check).is_file() {
        return Err(format!("{check} is not a file"));
    }
    std::process::Command::new(&program)
        .args(&args)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    Ok(())
}

/// Write a file to a path the save dialog handed back.
///
/// Only ever called with a path the user just chose in a dialog, but
/// this is a command that writes to disk and it checks anyway: an
/// absolute path, and nothing that would land inside this app's own
/// state directory, which is the one place a mistaken write could take
/// the daemon's sessions with it.
#[tauri::command(async)]
fn write_export(path: String, contents: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if !p.is_absolute() {
        return Err("the export path has to be absolute".into());
    }
    if p.starts_with(mux::state_dir()) {
        return Err("not into the app's own state directory".into());
    }
    std::fs::write(p, contents).map_err(|e| format!("could not write {path}: {e}"))
}

/// Whether a path names a file that is there.
///
/// Asked before a link is offered, not after it is clicked: a path that
/// does not exist should not look clickable in the first place. Cheap
/// enough to ask per hover, which is the only time it is asked.
#[tauri::command(async)]
fn file_exists(path: String) -> bool {
    std::path::Path::new(&path).is_file()
}

/// This process's app id when it runs from the MSIX (Store) package:
/// `<family>!GTerminal`. None unpackaged.
fn package_app_id() -> Option<String> {
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentApplicationUserModelId;
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // Zero is success; unpackaged it is APPMODEL_ERROR_NO_APPLICATION.
    let ok = unsafe { GetCurrentApplicationUserModelId(&mut len, buf.as_mut_ptr()) } == 0;
    ok.then(|| String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize])).filter(|s| !s.is_empty())
}

/// A toast. Windows shows one only for an app it knows by the id the
/// toast names. The notification plugin names the bundle identifier,
/// which the MSI and setup.exe register (their Start menu shortcut
/// carries it) but the MSIX does not: there the app is known by its
/// package app id, and a toast under any other id is dropped without a
/// word - every toast the Store build sent was. So packaged, the toast
/// goes out under the package's id, as the GPU window's do. Returns the
/// id used, for the log.
#[tauri::command(async)]
fn toast(app: tauri::AppHandle, title: String, body: String) -> Result<String, String> {
    if let Some(id) = package_app_id() {
        tauri_winrt_notification::Toast::new(&id).title(&title).text1(&body).show().map_err(|e| format!("{e:?}"))?;
        return Ok(id);
    }
    use tauri_plugin_notification::NotificationExt;
    app.notification().builder().title(title).body(body).show().map_err(|e| e.to_string())?;
    Ok(app.config().identifier.clone())
}

/// Where the logs live, so the window can offer to open the folder.
#[tauri::command]
fn package_family_name() -> Option<String> {
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    let mut len: u32 = 0;
    unsafe {
        // The first call only sizes the buffer. Unpackaged it fails with
        // APPMODEL_ERROR_NO_PACKAGE and leaves the length at zero, which
        // is the case that matters here.
        GetCurrentPackageFamilyName(&mut len, std::ptr::null_mut());
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if GetCurrentPackageFamilyName(&mut len, buf.as_mut_ptr()) != 0 {
            return None;
        }
        // len counts the terminating nul on success.
        let text = String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]);
        (!text.is_empty()).then_some(text)
    }
}

/// Where a path under %LOCALAPPDATA% really lives for a packaged app.
///
/// Packaged, those writes are redirected into the package's LocalCache,
/// so the path the environment variable gives is not where the files are.
/// Showing it sends someone to a folder that is empty or absent, and
/// handing it to a file manager - which is not in the package, and so is
/// not redirected - opens nothing at all. That is both halves of the
/// report this fixes: the path is wrong and the button does nothing.
///
/// Pure, and separate from the API call, because the composition is the
/// part that can be wrong in a way nobody notices until they are looking
/// for a log file that is not there.
fn redirected_local(dir: &std::path::Path, local_appdata: &std::path::Path, family: &str) -> Option<std::path::PathBuf> {
    let rest = dir.strip_prefix(local_appdata).ok()?;
    Some(
        local_appdata
            .join("Packages")
            .join(family)
            .join("LocalCache")
            .join("Local")
            .join(rest),
    )
}

/// Where the logs live, so the window can offer to open the folder.
#[tauri::command]
fn logs_path() -> String {
    let dir = mux::state_dir_path();
    // Create it first: a path that does not exist cannot be resolved, and
    // on a fresh install nothing has written here yet.
    let _ = std::fs::create_dir_all(&dir);

    // Packaged builds *may* have their %LOCALAPPDATA% writes redirected
    // into the package's LocalCache. Measured on a real install, this one
    // does not: its daemon writes daemon.port, sessions and history to the
    // ordinary path, and the LocalCache folder does not exist at all.
    //
    // So the redirected location is only ever believed when it already
    // holds state and the ordinary path does not. It is never created to
    // find out, because creating it is what turns "probably over there"
    // into "here is an empty folder, this must be it" - which is a worse
    // answer than the wrong path that was reported in the first place.
    if !has_state(&dir) {
        if let (Some(family), Ok(local)) = (package_family_name(), std::env::var("LOCALAPPDATA")) {
            if let Some(mapped) = redirected_local(&dir, std::path::Path::new(&local), &family) {
                if has_state(&mapped) {
                    return mapped.to_string_lossy().into_owned();
                }
            }
        }
    }

    let real = std::fs::canonicalize(&dir).unwrap_or(dir);
    let shown = real.to_string_lossy().into_owned();
    // Canonicalising yields a \\?\ prefix, which is correct and which
    // no file manager should be asked to display.
    shown.strip_prefix(r"\\\\?\\").unwrap_or(&shown).to_string()
}

/// Whether a directory holds anything at all. "The logs are over there"
/// is only worth saying about a folder with something in it.
fn has_state(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

/// Append one line to the UI event log.
///
/// The transcripts record what the *shell* printed. Nothing recorded what
/// the window did — which menu opened, what was chosen, where a paste
/// came from — so a report like "hovering Paste pastes" could not be
/// checked against anything: the shell sees identical text whether it was
/// clicked, hovered, or typed. This is that missing half.
///
/// Never the clipboard's contents: a log people are asked to send should
/// not carry what they copied. Sizes and counts only.
#[tauri::command]
fn log_ui(line: String) -> Result<(), String> {
    use std::io::Write;
    let dir = mux::state_dir_path();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("ui.log");
    // Bounded, and trimmed to its newest half rather than deleted, so a
    // long session cannot grow it without limit and a trim cannot throw
    // away the entry someone is looking for.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > UI_LOG_MAX) {
        if let Ok(bytes) = std::fs::read(&path) {
            let tail = &bytes[bytes.len() - (UI_LOG_MAX as usize) / 2..];
            let start = tail.iter().position(|&b| b == b'\n').map(|p| p + 1).unwrap_or(0);
            let _ = std::fs::write(&path, &tail[start..]);
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(f, "{line}").map_err(|e| e.to_string())
}

const UI_LOG_MAX: u64 = 2 * 1024 * 1024;

/// Who the daemon is: protocol, version, pid. Empty fields mean a daemon
/// old enough not to report them, which is itself the answer.
#[tauri::command(async)]
fn daemon_info() -> Result<Value, String> {
    let stream = match mux::client::connect() {
        Ok(s) => s,
        Err(_) => return Ok(serde_json::json!({})),
    };
    let v = mux::client::request(stream, &Request::List)?;
    Ok(serde_json::json!({
        "protocol": v.get("protocol"),
        "version": v.get("version"),
        "pid": v.get("pid"),
        // Absent on any daemon older than the shutdown verb, which is
        // exactly how the window tells the two cases apart.
        "can": v.get("can"),
        // The version the window is, so "is this daemon the one that
        // belongs to this build" is answerable at all. Protocol alone
        // cannot answer it: a daemon several releases old can be protocol
        // -compatible and still be missing every daemon-side fix since.
        "app": env!("GTERMINAL_VERSION"),
        // What the *window* needs, so the comparison is not duplicated in
        // two languages that can drift apart.
        "required": mux::PROTOCOL,
    }))
}

/// Ask the daemon to stand down once its last shell has gone.
///
/// The graceful half of replacing a daemon after an update. Nothing is
/// killed and nothing is lost: it stops when it is empty anyway, and the
/// next request starts the new build's. Returns how many live sessions it
/// is still waiting on, so the window can say so.
///
/// Err when the daemon predates the verb - that is the signal to fall
/// back to `restart_daemon`, not a failure to report.
#[tauri::command(async)]
fn retire_daemon() -> Result<Value, String> {
    let stream = mux::client::connect().map_err(|e| e.to_string())?;
    let v = mux::client::request(stream, &Request::Shutdown { when_idle: true })?;
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err("this daemon does not know how to stand down".into());
    }
    Ok(v)
}

/// Stop the running daemon so the next request starts a fresh one.
///
/// Asks first now. A daemon that knows the verb checkpoints everything and
/// exits cleanly, which is strictly better than being killed mid-write.
/// The kill stays as the fallback, because the daemon this exists for is
/// often by definition too old to know the request - and either way the
/// shells end, which is why this is only ever reached by someone pressing
/// a button that says so.
#[tauri::command(async)]
fn restart_daemon() -> Result<(), String> {
    let pid = match mux::client::connect() {
        Ok(stream) => mux::client::request(stream, &Request::List)
            .ok()
            .and_then(|v| v.get("pid").and_then(Value::as_u64)),
        Err(_) => None,
    };
    let Some(pid) = pid else {
        // Nothing running, or too old to say which process it is. Either
        // way the next request will start one.
        mux::client::ensure()?;
        return Ok(());
    };
    // Ask. A daemon new enough to answer writes its checkpoints and goes,
    // and the kill below then finds nothing to do.
    let asked = mux::client::connect()
        .ok()
        .and_then(|s| mux::client::request(s, &Request::Shutdown { when_idle: false }).ok())
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
        == Some(true);
    if asked {
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if mux::client::connect().is_err() {
                break;
            }
        }
    }
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output();
    }
    // Wait for it to actually go before starting another, or the new one
    // finds the port still held and gives up.
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if mux::client::connect().is_err() {
            break;
        }
    }
    mux::client::ensure()?;
    Ok(())
}

/// A session's saved output, without starting anything.
///
/// Deliberately not an attach: attaching to a session whose shell has
/// ended spawns a replacement, so a window that attached in order to show
/// you the history would be starting processes on your behalf every time
/// you glanced at one.
#[tauri::command(async)]
fn peek_session(id: u32) -> Result<String, String> {
    let stream = match mux::client::connect() {
        Ok(s) => s,
        Err(_) => mux::client::ensure()?,
    };
    let v = mux::client::request(stream, &Request::Peek { id })?;
    Ok(v.get("data").and_then(Value::as_str).unwrap_or("").to_string())
}

#[tauri::command]
fn write_session(state: State<PtyManager>, id: u32, data: String) -> Result<(), String> {
    send_to(&state, id, Request::Write { data })
}

#[tauri::command]
fn resize_session(state: State<PtyManager>, id: u32, cols: u16, rows: u16) -> Result<(), String> {
    send_to(&state, id, Request::Resize { cols, rows })
}

#[tauri::command]
fn detach_session(state: State<PtyManager>, id: u32) -> Result<(), String> {
    state.owners.lock().unwrap().remove(&id);
    let stream = state.attached.lock().unwrap().remove(&id);
    if let Some(mut stream) = stream {
        let _ = mux::write_line(&mut stream, &serde_json::to_value(Request::Detach).unwrap());
    }
    Ok(())
}

/// A session's name, kept by the daemon so the command line and the phone
/// call it what the window does (Request::Name). None clears it. An older
/// daemon cannot keep one; the window's own copy still works.
#[tauri::command(async)]
fn session_name(id: u32, name: Option<String>) -> Result<(), String> {
    let stream = mux::client::connect().map_err(|e| e.to_string())?;
    mux::client::request(stream, &Request::Name { id, name })?;
    Ok(())
}

/// The person has looked at this session: a finished agent becomes idle.
#[tauri::command(async)]
fn agent_seen(id: u32) -> Result<(), String> {
    mux::client::control(&Request::Seen { id })?;
    Ok(())
}

/// Claude Code's hooks for agent status (core's claude_plugin): whether
/// Claude is here, whether ours are installed, and exactly what installing
/// would change, for Settings to show before it is done.
#[tauri::command(async)]
fn claude_hooks_status() -> serde_json::Value {
    use gterminal_core::claude_plugin as cp;
    let preview = cp::home().map(|h| cp::preview(&h, env!("CARGO_PKG_VERSION"))).unwrap_or_default();
    match cp::installed() {
        None => serde_json::json!({ "claude": false, "found": false, "installed": false, "preview": preview }),
        Some(Ok(i)) => serde_json::json!({ "claude": true, "found": true, "installed": i, "preview": preview }),
        Some(Err(e)) => serde_json::json!({ "claude": true, "found": true, "installed": false, "error": e, "preview": preview }),
    }
}

#[tauri::command(async)]
fn claude_hooks_install() -> Result<(), String> {
    gterminal_core::claude_plugin::install(env!("CARGO_PKG_VERSION"))
}

#[tauri::command(async)]
fn claude_hooks_remove() -> Result<(), String> {
    gterminal_core::claude_plugin::remove()
}

/// Hermes Agent's, the same way (core's hermes_plugin).
#[tauri::command(async)]
fn hermes_hooks_status() -> serde_json::Value {
    use gterminal_core::{claude_plugin as cp, hermes_plugin as hp};
    let preview = cp::home().zip(hp::hermes_home()).map(|(h, hh)| hp::preview(&h, &hh, env!("CARGO_PKG_VERSION"))).unwrap_or_default();
    match hp::installed() {
        None => serde_json::json!({ "found": false, "installed": false, "preview": preview }),
        Some(Ok(i)) => serde_json::json!({ "found": true, "installed": i, "preview": preview }),
        Some(Err(e)) => serde_json::json!({ "found": true, "installed": false, "error": e, "preview": preview }),
    }
}

#[tauri::command(async)]
fn hermes_hooks_install() -> Result<(), String> {
    gterminal_core::hermes_plugin::install(env!("CARGO_PKG_VERSION"))
}

#[tauri::command(async)]
fn hermes_hooks_remove() -> Result<(), String> {
    gterminal_core::hermes_plugin::remove()
}

// ── agent tasks: a worktree per task, and a look at what it changed ─────
// (core's git module; the window only asks.)

#[tauri::command(async)]
fn git_info(cwd: String) -> Option<gterminal_core::git::RepoInfo> {
    gterminal_core::git::info(std::path::Path::new(&cwd))
}

#[tauri::command(async)]
fn task_start(request: gterminal_core::git::TaskRequest) -> Result<gterminal_core::git::Started, String> {
    gterminal_core::git::start_task(&request)
}

#[tauri::command(async)]
fn task_leftovers(path: String) -> Result<gterminal_core::git::Leftovers, String> {
    gterminal_core::git::task_leftovers(std::path::Path::new(&path))
}

/// Finish a task: end the sessions in its folder (at once, not the grace
/// period a closed tab gets, since their folder is about to go), then take
/// the worktree and its branch away. `force` only once the person has said
/// the work listed may be lost.
#[tauri::command(async)]
fn task_finish(path: String, sessions: Vec<u32>, force: bool) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    // Refused before anything is ended: a task with work in it is not
    // finished by ending its agent and then saying no.
    let left = gterminal_core::git::task_leftovers(p)?;
    if !force && !left.none() {
        return Err(format!("{} uncommitted file(s) and {} unmerged commit(s) would be lost", left.uncommitted.len(), left.unmerged));
    }
    for id in sessions {
        let _ = mux::client::control(&Request::Kill { id });
        let _ = mux::client::control(&Request::Kill { id });
    }
    gterminal_core::git::remove_task(p, force)
}

#[tauri::command(async)]
fn git_changes(dir: String) -> Result<Vec<gterminal_core::git::Change>, String> {
    gterminal_core::git::changes(std::path::Path::new(&dir))
}

#[tauri::command(async)]
fn git_diff(dir: String, file: String) -> Result<String, String> {
    gterminal_core::git::diff(std::path::Path::new(&dir), &file)
}

#[tauri::command(async)]
fn kill_session(id: u32) -> Result<(), String> {
    mux::client::control(&Request::Kill { id })?;
    Ok(())
}

#[tauri::command]
fn get_config() -> serde_json::Value {
    mux::read_config()
}

#[tauri::command]
fn set_config(value: serde_json::Value) -> Result<(), String> {
    mux::write_config(&value)
}

/// Make the remote-control server match the config it is handed.
///
/// The config comes in as an argument rather than being read back off
/// disk, because the frontend debounces its writes by 300ms: reading the
/// file here would start the server against whatever was in it *before*
/// the toggle the user just moved, and the settings page would then show
/// the state it had a moment ago.
#[tauri::command(async)]
fn remote_sync(config: serde_json::Value) -> serde_json::Value {
    remote::sync(&config)
}

#[tauri::command(async)]
fn remote_status() -> serde_json::Value {
    remote::status()
}

/// A new token, generated where the operating system's random generator
/// is. Returned rather than written: the frontend owns config.json, and
/// two writers to one file is how a setting gets lost.
#[tauri::command(async)]
fn remote_new_token() -> String {
    remote::new_token()
}

// ── approve-on-desktop pairing ─────────────────────────────────────────
//
// A device with no token asks to pair and is shown a short code; the
// desktop approves it against that code and the device is handed the
// token. These three read and change the in-memory list of waiting
// requests. Off unless the user turned on remote_pairing.

/// The pairings still waiting for a decision, for the desktop to show.
/// Each is a handle, the code the device is displaying, and a guess at
/// the device - never a token.
#[tauri::command(async)]
fn remote_pending_pairs() -> Vec<serde_json::Value> {
    remote::pending_pairs()
}

/// Approve a waiting pairing by its handle. The next poll from that
/// device receives the token. True if it was waiting and is now approved.
#[tauri::command(async)]
fn remote_approve_pair(id: String) -> bool {
    remote::approve_pair(&id)
}

/// Reject a waiting pairing by its handle. The device is told no and
/// never sees a token.
#[tauri::command(async)]
fn remote_reject_pair(id: String) -> bool {
    remote::reject_pair(&id)
}

// ── weather and air quality ────────────────────────────────────────────

/// The last report, and what was asked for to get it.
///
/// The status bar ticks every second and these are free, keyless services
/// someone else pays for. Ten minutes is far fresher than the weather
/// changes and roughly 600 times fewer requests than the tick rate.
static WEATHER_CACHE: Mutex<Option<(String, weather::Report)>> = Mutex::new(None);
const WEATHER_TTL_MS: u64 = 10 * 60 * 1000;

/// Weather and air quality for a postcode.
///
/// The current track from Windows' system media controls, or null when
/// nothing is playing. Read locally and sent nowhere — see nowplaying.rs.
/// `(async)` because the WinRT calls block on the album-art read; the
/// frontend only asks while the setting is on, so the poll, not a gate
/// here, is what keeps it quiet.
#[tauri::command(async)]
fn now_playing(art: bool) -> Option<serde_json::Value> {
    nowplaying::current(art)
}

/// Nothing is requested until a postcode is set: this is the only thing the
/// app sends anywhere that says something about where you are, so it is
/// blank by default, the same as the optional AI endpoint. See PRIVACY.md.
#[tauri::command(async)]
async fn weather_report(
    zip: String,
    country: String,
    fahrenheit: bool,
    force: bool,
) -> Result<weather::Report, String> {
    let key = format!("{}|{}|{fahrenheit}", zip.trim().to_lowercase(), country.trim().to_lowercase());
    if !force {
        if let Some((k, r)) = WEATHER_CACHE.lock().unwrap().as_ref() {
            let age = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0)
                .saturating_sub(r.fetched_ms);
            if k == &key && age < WEATHER_TTL_MS {
                return Ok(r.clone());
            }
        }
    }
    let (z, c) = (zip.clone(), country.clone());
    let report = tauri::async_runtime::spawn_blocking(move || weather::fetch(&z, &c, fahrenheit))
        .await
        .map_err(|e| format!("the weather lookup did not come back: {e}"))??;
    *WEATHER_CACHE.lock().unwrap() = Some((key, report.clone()));
    Ok(report)
}

// ── Claude Code usage ────────────────────────────────────────────────

/// The last report and when it was fetched. stats-cache.json is one
/// small file, not hundreds of transcripts, but it is still a disk read
/// off the status bar's per-second tick, and a minute-old number is
/// plenty fresh for something Claude Code itself only recomputes on its
/// own schedule (see `Report::stale`).
static CLAUDE_USAGE_CACHE: Mutex<Option<(std::time::Instant, claude_usage::Report)>> = Mutex::new(None);
const CLAUDE_USAGE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// Token usage Claude Code itself recorded, read from its own
/// `%USERPROFILE%\.claude\stats-cache.json`. Never fails outward - a
/// missing `.claude` directory, a missing or unreadable cache file, or a
/// shape that has changed since this was written, all come back as
/// `Report { available: false, .. }` so the status item can show "—"
/// instead of breaking the bar.
#[tauri::command(async)]
async fn claude_usage() -> claude_usage::Report {
    if let Some((at, report)) = CLAUDE_USAGE_CACHE.lock().unwrap().as_ref() {
        if at.elapsed() < CLAUDE_USAGE_TTL {
            return report.clone();
        }
    }
    // Same variable the rest of this file uses to find the user's home
    // directory (see mux.rs); nothing to read if it isn't set.
    let Ok(home) = std::env::var("USERPROFILE") else {
        return claude_usage::Report::default();
    };
    let dir = std::path::PathBuf::from(home).join(".claude");
    let report = tauri::async_runtime::spawn_blocking(move || claude_usage::fetch_today(&dir))
        .await
        .unwrap_or_default();
    *CLAUDE_USAGE_CACHE.lock().unwrap() = Some((std::time::Instant::now(), report.clone()));
    report
}

// ── updating an installed build ────────────────────────────────────────
// The Store round trip is submission, certification and a wait measured in
// hours. Right for a release, wrong for finding out whether a fix works, so
// an installer build can fetch its own versions and install any of them -
// going back as easily as forward, because an update that breaks something
// has to be undoable on the spot.

/// What this build is, and whether it may update itself at all.
#[tauri::command(async)]
fn update_status() -> serde_json::Value {
    let cfg = mux::read_config();
    let pinned = cfg
        .get("update_pin")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    serde_json::json!({
        "version": env!("GTERMINAL_VERSION"),
        "channel": mux::channel(),
        // A packaged install is the Store's to update. Saying so lets the
        // settings page explain itself instead of offering a button that
        // would quietly install a second copy of the app.
        "supported": update::updates_supported(package_family_name().is_some()),
        "packaged": package_family_name().is_some(),
        "pinned": pinned,
        "auto": cfg.get("update_auto").and_then(|v| v.as_bool()).unwrap_or(true),
        // Dev builds are published as pre-releases, so on that channel
        // pre-releases are the ordinary supply rather than an opt-in.
        "prerelease": cfg
            .get("update_prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(mux::channel() == "dev"),
    })
}

/// Every version that can be installed, newest first.
#[tauri::command(async)]
async fn update_versions() -> Result<Vec<update::Version>, String> {
    tauri::async_runtime::spawn_blocking(update::fetch_versions)
        .await
        .map_err(|e| format!("the version list did not come back: {e}"))?
}

/// What this build would install on its own, if anything. Null when it is
/// already current, pinned, or not an updatable build.
#[tauri::command(async)]
async fn update_check() -> Result<Option<update::Version>, String> {
    let cfg = mux::read_config();
    let packaged = package_family_name().is_some();
    // A packaged (Store) build cannot install an update itself — and
    // update_install still refuses to, below — but its owner deserves to
    // know a newer one shipped rather than sit silently on an old version,
    // which is exactly the trap this closes. So the check runs for it too;
    // only the installing stays the Store's job. Auto-update and pinning
    // are installer-build controls with nothing to honour on a Store build,
    // and the Store ships stable only, so a pre-release is never the update
    // a packaged build is behind on.
    if !packaged && !cfg.get("update_auto").and_then(|v| v.as_bool()).unwrap_or(true) {
        return Ok(None);
    }
    let pin = if packaged {
        String::new()
    } else {
        cfg.get("update_pin")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let pre = if packaged {
        false
    } else {
        cfg.get("update_prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(mux::channel() == "dev")
    };
    let list = tauri::async_runtime::spawn_blocking(update::fetch_versions)
        .await
        .map_err(|e| format!("the version list did not come back: {e}"))??;
    Ok(
        update::choose_update(env!("GTERMINAL_VERSION"), &list, Some(pin.as_str()), pre)
            .cloned(),
    )
}

/// Install a named version - newer or older, it is the same action.
///
/// The tag is looked up in the list this build fetched rather than trusting
/// a URL from the caller: a command that downloads and runs whatever URL it
/// is handed is a remote code execution hole with an update button on it.
#[tauri::command(async)]
async fn update_install(tag: String) -> Result<(), String> {
    if !update::updates_supported(package_family_name().is_some()) {
        return Err(
            "this is a Store install - updating it is the Store's job, not this button's".into(),
        );
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        let list = update::fetch_versions()?;
        let found = list
            .into_iter()
            .find(|v| v.tag == tag || v.version == tag)
            .ok_or_else(|| format!("no published version called {tag}"))?;
        let path = update::download(&found)?;
        Ok::<_, String>((found, path))
    })
    .await
    .map_err(|e| format!("the download did not come back: {e}"))??;

    let (found, path) = chosen;
    update::launch_installer(&path)?;
    // Into the same log the paste and menu entries go to: when an update
    // goes wrong, which version was installed and from where is the first
    // thing anyone needs and the last thing they can reconstruct.
    let _ = log_ui(format!(
        "update: installing {} from {}",
        found.version,
        path.display()
    ));
    // The installer replaces the files this process is running from, and on
    // Windows that fails while they are open. The daemon is deliberately
    // left alone: it runs from its own copy beside the sessions, so the
    // shells stay up across the update and the new build reattaches.
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(600));
        std::process::exit(0);
    });
    Ok(())
}

/// A history transcript row for the History page. `stem` names the
/// transcript file pair; `bytes` is the transcript's size on disk.
#[derive(serde::Serialize)]
struct HistoryEntry {
    stem: String,
    id: u32,
    created_ms: u64,
    ended_ms: Option<u64>,
    cwd: String,
    shell: String,
    bytes: u64,
}

#[tauri::command(async)]
fn history_list() -> Result<Vec<HistoryEntry>, String> {
    let dir = mux::history_dir();
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(meta) = std::fs::read_to_string(&p)
                .ok()
                .and_then(|t| serde_json::from_str::<mux::HistoryMeta>(&t).ok())
            else {
                continue;
            };
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let bytes = std::fs::metadata(dir.join(format!("{stem}.log")))
                .map(|m| m.len())
                .unwrap_or(0);
            out.push(HistoryEntry {
                stem,
                id: meta.id,
                created_ms: meta.created_ms,
                ended_ms: meta.ended_ms,
                cwd: meta.cwd,
                shell: meta.shell,
                bytes,
            });
        }
    }
    out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms));
    Ok(out)
}

/// A transcript's file stem, "{created_ms}-{id}".
///
/// Digits and dashes only. The stem arrives from the window and is joined
/// onto the history directory to open a file, so this is the whole reason
/// that join cannot be talked into leaving the directory: a stem carrying
/// a separator, a drive letter or `..` is not a stem. Pulled out of
/// `history_read` so it can be tested against the strings someone would
/// actually try, rather than trusted because the comment says so.
fn valid_stem(stem: &str) -> bool {
    !stem.is_empty() && stem.chars().all(|c| c.is_ascii_digit() || c == '-')
}

#[tauri::command(async)]
fn history_read(stem: String) -> Result<String, String> {
    if !valid_stem(&stem) {
        return Err("bad stem".into());
    }
    let bytes = std::fs::read(mux::history_dir().join(format!("{stem}.log")))
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(serde::Serialize)]
struct LaunchInfo {
    args: Vec<String>,
    exe: String,
    /// Which channel this window is running as: empty for the ordinary
    /// build, "elevated" for one opened through UAC. The window says so
    /// out loud, because an administrator shell that looks like any
    /// other is a hazard rather than a convenience.
    channel: String,
}

/// CLI args + exe path, so the frontend can honor launch flags like
/// `--workspace <name>` and build shortcut command lines.
#[tauri::command]
fn launch_info() -> LaunchInfo {
    LaunchInfo {
        args: std::env::args().skip(1).collect(),
        exe: std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        channel: mux::channel().to_string(),
    }
}

/// Write a Windows .lnk at `path` that launches this exe with
/// `--workspace "<workspace>"`. Uses the WScript.Shell COM object via
/// PowerShell — no extra crate, and it produces a real shell link.
#[tauri::command(async)]
fn create_shortcut(path: String, workspace: String) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .into_owned();
    // Values land inside PowerShell single-quoted strings, where the only
    // metacharacter is the single quote itself (escaped by doubling).
    let esc = |s: &str| s.replace('\'', "''");
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.Arguments = '--workspace \"{}\"'; \
         $s.IconLocation = '{},0'; \
         $s.Save()",
        esc(&path),
        esc(&exe),
        esc(&workspace).replace('"', ""),
        esc(&exe)
    );
    let out = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output()
            .map_err(|e| e.to_string())?
    };
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(())
}

/// The window fades, rather than moving or being animated in the page.
///
/// It used to slide: ten `set_position` calls with the UI thread asleep
/// between them, each forcing WebView2 to re-composite the whole window.
/// You saw ten discrete positions rather than motion — the jankiest thing
/// in the app. Animating the *content* instead is smooth but wrong: the
/// window stays put and opaque, so the terminal dissolves and leaves a
/// dark rectangle sitting there until the window finally goes.
///
/// Layered-window alpha fades the window itself, chrome and all, and DWM
/// does the compositing — no repaint per step, and nothing for the page
/// to be involved in. The layered style is set once on first use and left
/// alone; alpha 255 is indistinguishable from a plain window.
const FADE_MS: u64 = 140;
const FADE_STEPS: u32 = 16;

/// Alpha at step `i`, eased so most of the change happens early — quick
/// rather than slow, at the same duration.
fn fade_alpha(i: u32, steps: u32, appearing: bool) -> u8 {
    let t = (i as f64 / steps as f64).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    let level = if appearing { eased } else { 1.0 - eased };
    (level * 255.0).round() as u8
}

#[cfg(windows)]
fn set_window_alpha(win: &tauri::WebviewWindow, alpha: u8) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA,
        WS_EX_LAYERED,
    };
    let Ok(hwnd) = win.hwnd() else { return };
    let h = hwnd.0 as *mut core::ffi::c_void;
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        if ex & (WS_EX_LAYERED as isize) == 0 {
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
        }
        SetLayeredWindowAttributes(h, 0, alpha, LWA_ALPHA);
    }
}

/// Stop the window being layered.
///
/// WS_EX_LAYERED is how the fade works, and it is not free: a layered
/// window is composited down a different path, which for a WebView2
/// window showing a terminal means redraws that were free are no longer
/// free. Left set — which is what happened, since the style was applied
/// on the first fade and never removed — every keystroke after the first
/// summon pays for an animation that finished long ago.
///
/// So it goes back off the moment the fade is done. The window spends
/// microseconds layered per hide, instead of the rest of its life.
#[cfg(windows)]
fn clear_window_layer(win: &tauri::WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_LAYERED,
    };
    let Ok(hwnd) = win.hwnd() else { return };
    let h = hwnd.0 as *mut core::ffi::c_void;
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        if ex & (WS_EX_LAYERED as isize) == 0 {
            return;
        }
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
        // The style change needs a frame change to be picked up.
        SetWindowPos(
            h,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(windows)]
fn fade(win: &tauri::WebviewWindow, appearing: bool) {
    for i in 0..=FADE_STEPS {
        set_window_alpha(win, fade_alpha(i, FADE_STEPS, appearing));
        std::thread::sleep(std::time::Duration::from_millis(
            FADE_MS / (FADE_STEPS as u64 + 1),
        ));
    }
}

/// Bumped every time the window is summoned. A fade-out that finds it
/// changed knows someone asked for the window back mid-fade and leaves it
/// alone — otherwise a quick press-press-press would hide a window that
/// had just been summoned, a hundred milliseconds after it appeared.
static SUMMON_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Fade out, then hide. Off the UI thread: sleeping on it would freeze
/// the window for exactly the span the fade needs to be drawn in.
fn leave(win: &tauri::WebviewWindow, app: &AppHandle) {
    use std::sync::atomic::Ordering;
    let win = win.clone();
    let handle = app.clone();
    let gen = SUMMON_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        #[cfg(windows)]
        fade(&win, false);
        if SUMMON_GEN.load(Ordering::SeqCst) != gen {
            // Summoned while it was on its way out. Undo the fade rather
            // than the summon.
            #[cfg(windows)]
            {
                set_window_alpha(&win, 255);
                clear_window_layer(&win);
            }
            return;
        }
        let _ = win.hide();
        // Opaque again while hidden. Whatever shows it next — the tray,
        // a second instance, the hotkey with the animation since turned
        // off — must never get a window that is still transparent.
        #[cfg(windows)]
        {
            set_window_alpha(&win, 255);
            clear_window_layer(&win);
        }
        let _ = apply_tray_text(&handle);
    });
}

fn animate() -> bool {
    mux::read_config()
        .get("summon_animation")
        .and_then(|v| v.as_str())
        .unwrap_or("slide")
        != "none"
}

/// Bring the window back from wherever it went — hidden, minimized, or
/// merely buried. Focus, not visibility, is what decides: a window you
/// can see but cannot type into still needs raising.
fn summon(app: &AppHandle) {
    SUMMON_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(win) = focused_window(app) {
        if win.is_minimized().unwrap_or(false) {
            let _ = win.unminimize();
        }
        let hidden = !win.is_visible().unwrap_or(true);
        let fading = hidden && animate();
        // Transparent *before* the show, so the window never appears at
        // full strength for a frame and then restarts the fade — which is
        // what made the old arrival read as a jerk rather than a fade.
        //
        // The window is still never moved: sliding it on the way in races
        // the show that was just requested and it can fail to appear at
        // all, measured at zero successes in six attempts. Alpha does not
        // touch position or size, so it has nothing to race.
        #[cfg(windows)]
        if fading {
            set_window_alpha(&win, 0);
        }
        let _ = win.show();
        let _ = win.set_focus();
        #[cfg(windows)]
        if fading {
            let w = win.clone();
            std::thread::spawn(move || {
                fade(&w, true);
                // Land exactly on opaque, whatever the arithmetic did,
                // and then stop paying for the layer.
                set_window_alpha(&w, 255);
                clear_window_layer(&w);
            });
        }
    }
}

/// The window the summon hotkey and the tray mean.
///
/// With more than one window open, "the window" stops being a fact and
/// becomes a choice. The last one focused is the answer that needs no
/// explaining - it is the one you were just using - and it degrades
/// correctly: with a single window it is always that window.
static LAST_FOCUSED: Mutex<Option<String>> = Mutex::new(None);

fn focused_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let label = LAST_FOCUSED.lock().unwrap().clone();
    label
        .and_then(|l| app.get_webview_window(&l))
        .or_else(|| app.get_webview_window("main"))
        .or_else(|| app.webview_windows().into_values().next())
}

/// Ask another window to take a session.
///
/// Not a transfer this end performs: the target window attaches, the
/// daemon hands the session over because the newest attach wins, and the
/// window that had it is told and drops its tab. All of that already
/// exists - moving a tab is just asking the other window to open it.
#[tauri::command]
fn move_session(app: AppHandle, id: u32, to: String) -> Result<(), String> {
    if app.get_webview_window(&to).is_none() {
        return Err(format!("no window {to}"));
    }
    app.emit_to(to.as_str(), "adopt-session", id)
        .map_err(|e| e.to_string())
}

/// The labels already in use, so the frontend can pick a free one.
#[tauri::command]
fn window_labels(app: AppHandle) -> Vec<String> {
    app.webview_windows().keys().cloned().collect()
}

/// Everything that must happen to a window, whichever window it is.
///
/// Attached by the builder rather than per window, because windows are
/// created by the page now and a per-window hook only ever covered the
/// first one - which is how a closed window went on owning its sessions.
fn on_any_window_event(win: &tauri::Window, event: &tauri::WindowEvent) {
    let handle = win.app_handle().clone();
    let label = win.label().to_string();
    match event {
        tauri::WindowEvent::Focused(true) => {
            *LAST_FOCUSED.lock().unwrap() = Some(label);
        }
        // A window that has gone cannot own a session. Released here
        // rather than from the page, because a window can also be
        // destroyed without its JavaScript getting a say.
        tauri::WindowEvent::Destroyed => release_window_sessions(&handle, &label),
        // Closing the last window hides it to the tray, which is what
        // keeps the summon hotkey worth having. Closing any other simply
        // closes it.
        tauri::WindowEvent::CloseRequested { api, .. } => {
            let last = handle.webview_windows().len() <= 1;
            if last && close_hides() {
                api.prevent_close();
                if let Some(w) = handle.get_webview_window(&win.label().to_string()) {
                    if animate() {
                        leave(&w, &handle);
                    } else {
                        let _ = w.hide();
                        let _ = apply_tray_text(&handle);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Detach every session a window holds, so they read as free again.
fn release_window_sessions(handle: &AppHandle, label: &str) {
    let Some(state) = handle.try_state::<PtyManager>() else { return };
    let mine: Vec<u32> = state
        .owners
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, owner)| owner.as_str() == label)
        .map(|(id, _)| *id)
        .collect();
    for id in mine {
        state.owners.lock().unwrap().remove(&id);
        let stream = state.attached.lock().unwrap().remove(&id);
        if let Some(mut stream) = stream {
            let _ = mux::write_line(&mut stream, &serde_json::to_value(Request::Detach).unwrap());
        }
    }
}

/// When a window's renderer was last brought back, per window.
static RENDERER_RELOADED: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);

/// Bring a window back when its renderer dies, and record why it died.
///
/// A dead renderer is WebView2's grey "This page is having a problem"
/// page with a sad face. The host process lives on, so no window event
/// fires and the page cannot log its own death: until this, the only
/// remedy was restarting the app and the only record was nothing.
///
/// The sessions are safe in the daemon, so recovery is a reload. That
/// is not enough by itself: this process still holds the dead page's
/// attach connections, so the daemon reports those sessions as attached
/// and a fresh page skips every one of them (see `adoptable` in
/// restore.ts). Release them first, as a destroyed window would.
///
/// At most one reload per window every 30s. A page that crashes as it
/// loads stays on the sad face rather than flickering forever, and the
/// log says so.
#[cfg(windows)]
fn watch_renderer(webview: &tauri::Webview) {
    let handle = webview.app_handle().clone();
    let label = webview.label().to_string();
    let _ = webview.with_webview(move |pw| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2ProcessFailedEventArgs2, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        };
        use webview2_com::ProcessFailedEventHandler;
        use windows::core::Interface;
        let Ok(core) = pw.controller().CoreWebView2() else { return };
        let mut token = Default::default();
        let _ = core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |sender, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = Default::default();
                args.ProcessFailedKind(&mut kind)?;
                let (mut reason, mut exit) = (Default::default(), 0i32);
                if let Ok(more) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                    let _ = more.Reason(&mut reason);
                    let _ = more.ExitCode(&mut exit);
                }
                let renderer = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED;
                let reload = renderer && {
                    let mut seen = RENDERER_RELOADED.lock().unwrap();
                    let seen = seen.get_or_insert_with(HashMap::new);
                    let now = std::time::Instant::now();
                    let recent = seen
                        .get(&label)
                        .is_some_and(|t| now.duration_since(*t) < std::time::Duration::from_secs(30));
                    if !recent {
                        seen.insert(label.clone(), now);
                    }
                    !recent
                };
                // Kind, reason and exit code are WebView2's own numbers:
                // COREWEBVIEW2_PROCESS_FAILED_KIND / _REASON, and the
                // process's NTSTATUS (e.g. -1073741819 = access violation,
                // -536870904 = out of memory).
                let _ = log_ui(
                    serde_json::json!({
                        "t": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        "ev": "error.webview",
                        "window": label,
                        "kind": kind.0,
                        "reason": reason.0,
                        "exitCode": exit,
                        "reloaded": reload,
                    })
                    .to_string(),
                );
                if reload {
                    release_window_sessions(&handle, &label);
                    if let Some(core) = sender {
                        core.Reload()?;
                    }
                }
                Ok(())
            })),
            &mut token,
        );
    });
}

/// Is this window the one the user is looking at?
///
/// Asked of the OS rather than of Tauri's `is_focused`, which answers for
/// the *window* while the keyboard focus sits in the WebView2 child. A
/// window plainly in front then reports itself unfocused, and the summon
/// hotkey — which hides only when it is already in front — did nothing on
/// the first press and worked on the second.
#[cfg(windows)]
fn is_foreground(win: &tauri::WebviewWindow) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let Ok(hwnd) = win.hwnd() else { return false };
    let fg = unsafe { GetForegroundWindow() };
    !fg.is_null() && fg == hwnd.0 as *mut core::ffi::c_void
}

/// One key, both directions: in front, put it away; anywhere else, bring
/// it here. Deliberately keyed on being in front rather than on being
/// visible — a window you can see but is buried behind three others
/// should come forward, not disappear, which is what a naive show/hide
/// gets wrong.
#[tauri::command]
fn summon_toggle(app: AppHandle) {
    let Some(win) = focused_window(&app) else {
        return;
    };
    let visible = win.is_visible().unwrap_or(false);
    let minimized = win.is_minimized().unwrap_or(false);
    #[cfg(windows)]
    let in_front = is_foreground(&win);
    #[cfg(not(windows))]
    let in_front = win.is_focused().unwrap_or(false);
    if visible && !minimized && in_front {
        if animate() {
            leave(&win, &app);
        } else {
            let _ = win.hide();
            let _ = apply_tray_text(&app);
        }
    } else {
        summon(&app);
    }
}

/// The close button hides to the tray by default, so the summon hotkey
/// keeps working once the window is out of the way — a hotkey that stops
/// working when you close the window is not much of a hotkey. Read fresh
/// from config each time so the setting takes effect without a restart.
fn close_hides() -> bool {
    mux::read_config()
        .get("close_action")
        .and_then(|v| v.as_str())
        .unwrap_or("hide")
        == "hide"
}

/// Spell an accelerator the way a person reads it. "Control" and
/// "Backquote" are how the shortcut has to be written for registration;
/// they are not what anyone calls those keys.
fn pretty_hotkey(accel: &str) -> String {
    accel
        .replace("Control", "Ctrl")
        .replace("Super", "Win")
        .replace("Backquote", "`")
        .replace("BracketLeft", "[")
        .replace("BracketRight", "]")
        .replace("Backslash", "\\")
        .replace("Semicolon", ";")
        .replace("Quote", "'")
        .replace("Comma", ",")
        .replace("Period", ".")
        .replace("Slash", "/")
        .replace("Minus", "-")
        .replace("Equal", "=")
}

fn summon_label() -> Option<String> {
    mux::read_config()
        .get("summon_hotkey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(pretty_hotkey)
}

/// Tooltip and menu text for the tray. Once the window is hidden the tray
/// is the only place left to ask "how do I get it back", so the answer
/// lives there permanently rather than in a notice shown once, at the one
/// moment nobody is looking at the tray.
fn tray_strings(key: Option<&str>, version: &str) -> (String, String) {
    tray_strings_with(key, version, None)
}

/// The same, plus whatever remote control is doing.
///
/// Split so the remote line can be tested without a config file, and so
/// there is one place that decides how the two sentences sit together.
/// The remote line goes second: "how do I get the window back" is the
/// question the tooltip exists for, and it stays the first answer.
fn tray_strings_with(
    key: Option<&str>,
    version: &str,
    remote: Option<&str>,
) -> (String, String) {
    let (tip, show) = tray_strings_base(key, version);
    match remote {
        Some(r) => (format!("{tip}\n{r}"), show),
        None => (tip, show),
    }
}

fn tray_strings_base(key: Option<&str>, version: &str) -> (String, String) {
    // The version belongs here because the tray is the one part of this
    // app that is always on screen, and because "which version am I
    // running" turned out to be worth answering at a glance: a machine
    // can sit on an old build for days while a newer one exists, and
    // every report made against it is then about code nobody is running.
    match key {
        Some(k) => (
            format!("GTerminal {version} — press {k} to show"),
            format!("Show GTerminal\t{k}"),
        ),
        None => (
            format!("GTerminal {version} — no summon hotkey set"),
            "Show GTerminal".into(),
        ),
    }
}

fn tray_text() -> (String, String) {
    let (tip, show) = tray_strings_with(
        summon_label().as_deref(),
        env!("GTERMINAL_VERSION"),
        remote::tray_line().as_deref(),
    );
    match TRAY_AGENTS.lock().unwrap().as_ref() {
        Some(a) => (format!("{tip}\n{}", a.line), show),
        None => (tip, show),
    }
}

/// What the tray last said about agents that need you (core agent::attention).
static TRAY_AGENTS: Mutex<Option<gterminal_core::agent::Attention>> = Mutex::new(None);

/// The agents in sessions some window has open, from the daemon's list -
/// any window's, the GPU window's too, since the tray is the one place
/// that sees past one window. None when Agent status is off, or nothing
/// needs you. A detached session's agent is left out: nothing marks one
/// seen, so it would keep the dot lit for a session nobody has open.
fn agent_attention() -> Option<gterminal_core::agent::Attention> {
    if mux::read_config().get("agent_status").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let stream = mux::client::connect().ok()?;
    let list = mux::client::request(stream, &Request::List).ok()?;
    let agents: Vec<gterminal_core::agent::AgentInfo> = list
        .get("sessions")?
        .as_array()?
        .iter()
        .filter(|s| s.get("attached").and_then(Value::as_bool) == Some(true))
        .filter_map(|s| serde_json::from_value(s.get("agent")?.clone()).ok())
        .collect();
    gterminal_core::agent::attention(&agents)
}

/// Put `now` on the tray when it differs from what is there: the line in
/// the tooltip, and a dot on the icon - red while one waits for you, blue
/// when one has finished.
fn apply_tray_agents(app: &AppHandle, now: Option<gterminal_core::agent::Attention>) {
    {
        let mut was = TRAY_AGENTS.lock().unwrap();
        if *was == now {
            return;
        }
        *was = now.clone();
    }
    let _ = apply_tray_text(app);
    let (Some(tray), Some(icon)) = (app.tray_by_id("main"), app.default_window_icon()) else {
        return;
    };
    let img = match &now {
        Some(a) => tauri::image::Image::new_owned(
            gterminal_core::agent::badge_icon(icon.rgba(), icon.width(), icon.height(), a.blocked),
            icon.width(),
            icon.height(),
        ),
        None => icon.clone().to_owned(),
    };
    let _ = tray.set_icon(Some(img));
}

fn apply_tray_text(app: &AppHandle) -> Result<(), String> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    let Some(tray) = app.tray_by_id("main") else {
        return Ok(());
    };
    let (tip, show_label) = tray_text();
    let show = MenuItem::with_id(app, "show", show_label, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let quit = MenuItem::with_id(app, "quit", "Quit GTerminal", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    // Remote control, when it is on. Enabled rather than greyed out, and
    // it opens the window: somebody reading this line wants the switch,
    // and the switch is in there.
    let menu = match remote::tray_line() {
        Some(line) => {
            let r = MenuItem::with_id(app, "show", line, true, None::<&str>)
                .map_err(|e| e.to_string())?;
            let sep2 = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
            Menu::with_items(app, &[&show, &sep, &r, &sep2, &quit]).map_err(|e| e.to_string())?
        }
        None => Menu::with_items(app, &[&show, &sep, &quit]).map_err(|e| e.to_string())?,
    };
    tray.set_menu(Some(menu)).map_err(|e| e.to_string())?;
    tray.set_tooltip(Some(&tip)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Called by the frontend whenever the hotkey setting changes, so the
/// tray never advertises a key that is no longer bound.
#[tauri::command]
fn refresh_tray(app: AppHandle) -> Result<(), String> {
    apply_tray_text(&app)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// The GPUI window, installed beside this one as an opt-in.
const GPUI_EXE: &str = "gterminal-gpui.exe";

fn gpui_exe() -> Option<std::path::PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name(GPUI_EXE);
    p.is_file().then_some(p)
}

/// Whether the "Window engine" setting is shown: only where the GPUI
/// window was installed with this one.
#[tauri::command(async)]
fn gpui_available() -> bool {
    gpui_exe().is_some()
}

/// Whether this launch should open the GPUI window instead of this one:
/// the setting asks for it, it is installed, and `--classic` (the way back
/// when it will not start) was not given.
fn wants_gpui(config: &serde_json::Value, args: &[String], installed: bool) -> bool {
    installed
        && !args.iter().any(|a| a == "--classic")
        && config.get("window_engine").and_then(|v| v.as_str()) == Some("gpui")
}

/// Hand the launch to the GPUI window when the setting asks for it. True
/// when it is running and this process should simply exit.
///
/// A window that fails to start must not leave the user with no terminal
/// at all, every launch: so the child is given a moment, and if it exits
/// with an error in that time, this window opens after all.
fn hand_off_to_gpui() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(exe) = gpui_exe() else { return false };
    if !wants_gpui(&mux::read_config(), &args, true) {
        return false;
    }
    // A child that cannot load (a missing DLL) would otherwise sit on the
    // loader's error box, neither running nor exited, and the wait below
    // would take it for a window that started. The error mode is
    // inherited: with critical errors failing instead of asking, it exits
    // at once with an error, and this window opens instead.
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        const SEM_FAILCRITICALERRORS: u32 = 0x0001;
        unsafe {
            let was = SetErrorMode(SEM_FAILCRITICALERRORS);
            SetErrorMode(was | SEM_FAILCRITICALERRORS);
        }
    }
    let Ok(mut child) = std::process::Command::new(&exe).args(&args).spawn() else {
        return false;
    };
    let until = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    while std::time::Instant::now() < until {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(_) => return true,
        }
    }
    true
}

pub fn run() {
    if std::env::args().any(|a| a == "--daemon") {
        mux::run_daemon();
        return;
    }
    // Before anything with a window, a tray or the single-instance lock.
    if hand_off_to_gpui() {
        return;
    }
    // The window's own coverage, for the same reason the daemon needs it.
    //
    // An instrumented process writes its .profraw from an exit handler, and
    // the visual scenes stop the app with Stop-Process -Force - so
    // everything the window does (run, the event handler, summon, leave,
    // the tray) was being collected and thrown away. The daemon flushes
    // from its own loop; the app has no equivalent, so it gets a thread.
    //
    // Compiled out entirely unless cargo-llvm-cov is building this.
    #[cfg(coverage)]
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(3));
        mux::flush_coverage();
    });
    // Single-instance is machine-wide: the plugin keys its mutex on the
    // app identifier, so *any* copy of GTerminal claims it - a Store
    // install, a development build, and every app a test suite starts.
    // One escape hatch, for the cases where more than one really is
    // wanted: a test driving several, or a build being compared against
    // an installed copy. Not a setting, because a user who launches the
    // app twice wants the window they already have.
    let allow_many = std::env::var("GTERMINAL_ALLOW_MULTI").is_ok();
    let mut builder = tauri::Builder::default();
    if !allow_many {
        builder = builder
        // First, per the plugin's own requirement. Launching the app again
        // - from the Store tile, a shortcut, a workspace link - used to
        // start a second copy: two windows, two tray icons, and two
        // claimants for one summon hotkey. The sessions were never at
        // stake (they live in the daemon), but the tray was, and a tray
        // icon that does not answer is worse than no tray icon.
        //
        // The second launch hands its arguments over and exits, so a
        // workspace shortcut still opens its workspace - in the window
        // that is already there.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            summon(app);
            let _ = app.emit("second-instance", argv);
        }));
    }
    builder
        .on_window_event(|win, event| on_any_window_event(win, event))
        // Every webview, including windows the page opens later.
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("renderer-watch")
                .on_webview_ready(|_webview| {
                    #[cfg(windows)]
                    watch_renderer(&_webview);
                })
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // Toasts for a command that finished while nobody was looking.
        // See shouldNotify in src/notify.ts for when one is worth
        // sending; this only installs the machinery.
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        // The summon hotkey is registered from the frontend, which owns the
        // config; this only installs the machinery.
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            // Remote control, if - and only if - the config on disk says
            // it was turned on. `sync` binds nothing for a config that
            // does not mention it, which is every config written before
            // this existed, so an upgrade opens no socket it did not
            // open yesterday.
            remote::sync(&mux::read_config());
            // And keep it following the windows.
            //
            // Polled rather than hooked onto every show, hide, summon,
            // leave, create and destroy path. There are seven of those
            // and the cost of missing one is a port left open with
            // nothing on screen saying so - which is the exact failure
            // this is here to prevent, so it gets the mechanism that
            // cannot miss rather than the one that is tidier. Two
            // seconds of latency on a state change nobody is watching.
            {
                let handle = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    let n = handle
                        .webview_windows()
                        .values()
                        .filter(|w| w.is_visible().unwrap_or(false))
                        .count() as u32;
                    if remote::set_windows(n) {
                        let _ = apply_tray_text(&handle);
                    }
                    apply_tray_agents(&handle, agent_attention());
                });
            }
            // The window is created hidden (visible:false) so the webview's
            // white pre-paint never flashes; the frontend shows it once the
            // theme is applied. Backstop: if the frontend never boots (dead
            // dev server, JS error), reveal the window after 5s anyway.
            // Tray icon: the app's only face once the window is hidden,
            // and the thing that makes a hidden window discoverable at all.
            {
                use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
                let (tip, show_label) = tray_text();
                let show = MenuItem::with_id(app, "show", show_label, true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "quit", "Quit GTerminal", true, None::<&str>)?;
                let menu = Menu::with_items(
                    app,
                    &[&show, &PredefinedMenuItem::separator(app)?, &quit],
                )?;
                let mut tray = TrayIconBuilder::with_id("main")
                    .tooltip(&tip)
                    .menu(&menu)
                    // Left-click summons; the menu is the right-click job,
                    // or the left click could never do anything else.
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "show" => summon(app),
                        "quit" => app.exit(0),
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            summon(tray.app_handle());
                        }
                    });
                if let Some(icon) = app.default_window_icon() {
                    tray = tray.icon(icon.clone());
                }
                tray.build(app)?;
            }

            if let Some(win) = app.get_webview_window("main") {
                // Closing hides by default rather than ending the process,
                // which is what keeps the summon hotkey alive. Sessions were
                // never at stake either way — they live in the daemon.
                // Turn off Edge's accelerator keys. WebView2 leaves them on
                // by default, which in a terminal means Ctrl+F opens
                // find-on-page over ours, Ctrl+P offers to print the app,
                // and Ctrl+R / F5 reload it out from under live sessions.
                // The frontend cancels these per-event too, but that only
                // works where a handler of ours has focus — this closes the
                // whole class regardless of focus.
                #[cfg(windows)]
                let _ = win.with_webview(|webview| unsafe {
                    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
                    use windows::core::Interface;
                    if let Ok(settings) = webview
                        .controller()
                        .CoreWebView2()
                        .and_then(|core| core.Settings())
                        .and_then(|s| s.cast::<ICoreWebView2Settings3>())
                    {
                        let _ = settings.SetAreBrowserAcceleratorKeysEnabled(false);
                    }
                    // Reading the clipboard makes WebView2 ask permission,
                    // the way a web page would. In a terminal it is not a
                    // web page asking: the user pressed Ctrl+V, or chose
                    // Paste from a menu they opened. A dialog in front of
                    // that is a bug, and it appears on every copy or paste
                    // until someone notices the "remember" box.
                    //
                    // Clipboard read is granted; everything else is left
                    // to the default, so a page that somehow asks for the
                    // camera still has to ask.
                    if let Ok(core) = webview.controller().CoreWebView2() {
                        use webview2_com::Microsoft::Web::WebView2::Win32::{
                            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
                            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                        };
                        use webview2_com::PermissionRequestedEventHandler;
                        let mut token = Default::default();
                        let _ = core.add_PermissionRequested(
                            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                                let Some(args) = args else { return Ok(()) };
                                let mut kind = Default::default();
                                args.PermissionKind(&mut kind)?;
                                if kind == COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ {
                                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)?;
                                }
                                Ok(())
                            })),
                            &mut token,
                        );
                    }
                });
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    if !win.is_visible().unwrap_or(true) {
                        let _ = win.show();
                    }
                });
            }
            Ok(())
        })
        .manage(PtyManager::default())
        .invoke_handler(tauri::generate_handler![
            gpui_available,
            toast,
            list_sessions,
            agent_seen,
            session_name,
            claude_hooks_status,
            claude_hooks_install,
            claude_hooks_remove,
            hermes_hooks_status,
            hermes_hooks_install,
            hermes_hooks_remove,
            git_info,
            task_start,
            task_leftovers,
            task_finish,
            git_changes,
            git_diff,
            create_session,
            attach_session,
            peek_session,
            daemon_info,
            restart_daemon,
            retire_daemon,
            logs_path,
            open_logs_folder,
            open_elevated_window,
            take_handoff,
            wsl_available,
            open_folder,
            open_at_line,
            file_exists,
            write_export,
            log_ui,
            summon_toggle,
            window_labels,
            move_session,
            write_session,
            resize_session,
            detach_session,
            kill_session,
            get_config,
            set_config,
            remote_sync,
            remote_status,
            remote_new_token,
            remote_pending_pairs,
            remote_approve_pair,
            remote_reject_pair,
            weather_report,
            now_playing,
            claude_usage,
            update_status,
            update_versions,
            update_check,
            update_install,
            history_list,
            history_read,
            launch_info,
            create_shortcut,
            refresh_tray,
            stats::system_stats,
            stats::perf_counters,
            stats::perf_objects,
            stats::perf_items,
            stats::status_command
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::{fade_alpha, pretty_hotkey, tray_strings, tray_strings_with, FADE_STEPS};

    /// A fade that does not reach both ends is worse than none: stopping
    /// short of 0 leaves a ghost of the window on screen after it should
    /// be gone, and stopping short of 255 leaves the one you summoned
    /// permanently see-through.
    #[test]
    fn a_fade_starts_and_ends_where_it_should() {
        assert_eq!(fade_alpha(0, FADE_STEPS, false), 255, "leaving starts opaque");
        assert_eq!(fade_alpha(FADE_STEPS, FADE_STEPS, false), 0, "and ends invisible");
        assert_eq!(fade_alpha(0, FADE_STEPS, true), 0, "arriving starts invisible");
        assert_eq!(fade_alpha(FADE_STEPS, FADE_STEPS, true), 255, "and ends opaque");
    }

    /// Monotonic, or the window flickers back the way it came.
    #[test]
    fn a_fade_only_moves_one_way() {
        let mut last = 256i32;
        for i in 0..=FADE_STEPS {
            let a = fade_alpha(i, FADE_STEPS, false) as i32;
            assert!(a <= last, "alpha went back up at step {i}: {a} after {last}");
            last = a;
        }
        // Eased: past halfway, most of the fade is already done.
        let half = fade_alpha(FADE_STEPS / 2, FADE_STEPS, false);
        assert!(half < 128, "the fade should be more than half gone by halfway: {half}");
    }

    /// Once the window is hidden the tray is the only place left to ask
    /// how to get it back, so it has to answer — and say so plainly when
    /// there is no answer, rather than implying a key that does nothing.
    #[test]
    fn the_tray_says_how_to_get_the_window_back() {
        let (tip, item) = tray_strings(Some("Alt+Space"), "9.9.9");
        assert!(tip.contains("Alt+Space"), "tooltip must name the key: {tip}");
        assert!(tip.contains("9.9.9"), "tooltip must name the version: {tip}");
        assert!(item.contains("Alt+Space"), "menu item must name the key: {item}");
        assert!(item.starts_with("Show GTerminal"), "menu item is still an action: {item}");
        // A tab between label and key is what puts the key in the
        // accelerator column rather than in the middle of the label.
        assert!(item.contains('\t'), "key belongs in its own column: {item:?}");
    }

    #[test]
    fn with_no_hotkey_it_says_so() {
        let (tip, item) = tray_strings(None, "9.9.9");
        assert!(tip.contains("no summon hotkey"), "{tip}");
        // Still the version, even with no key to advertise: it is the
        // reason to look at the tooltip at all.
        assert!(tip.contains("9.9.9"), "tooltip must name the version: {tip}");
        assert_eq!(item, "Show GTerminal");
        assert!(!item.contains('\t'), "no key means no accelerator column: {item:?}");
    }

    /// Once the window is hidden the tray is the only surface left, and
    /// hidden is exactly the state in which somebody forgets a port onto
    /// their shells is open. So it says so there.
    #[test]
    fn the_tray_carries_the_remote_warning_when_there_is_one() {
        let (tip, item) = tray_strings_with(
            Some("Alt+Space"),
            "9.9.9",
            Some("Remote control: 1 connected, from the network"),
        );
        assert!(tip.contains("1 connected"), "the tooltip must say it: {tip}");
        // The window question still comes first. It is what the tooltip
        // was for, and it is what somebody staring at a tray icon needs.
        assert!(
            tip.find("Alt+Space") < tip.find("Remote control"),
            "how to get the window back stays the first answer: {tip}"
        );
        assert_eq!(item, "Show GTerminal	Alt+Space", "the action is unchanged: {item}");
    }

    /// And says nothing at all when the feature is off, rather than
    /// "Remote control: off" - a tray line about a feature nobody turned
    /// on is noise, and noise is what stops the real line being read.
    #[test]
    fn with_remote_off_the_tray_is_exactly_what_it_was() {
        assert_eq!(
            tray_strings_with(Some("Alt+Space"), "9.9.9", None),
            tray_strings(Some("Alt+Space"), "9.9.9")
        );
    }

    #[test]
    fn the_gpui_window_opens_only_when_asked_installed_and_not_overridden() {
        use super::wants_gpui;
        let gpui = serde_json::json!({"window_engine": "gpui"});
        let none: Vec<String> = vec![];
        assert!(wants_gpui(&gpui, &none, true));
        assert!(!wants_gpui(&gpui, &none, false), "not installed");
        assert!(!wants_gpui(&gpui, &["--classic".to_string()], true), "--classic");
        assert!(!wants_gpui(&serde_json::json!({}), &none, true), "unset is classic");
        assert!(!wants_gpui(&serde_json::json!({"window_engine": "classic"}), &none, true));
        assert!(wants_gpui(&gpui, &["--workspace".to_string(), "x".to_string()], true));
    }

    /// Packaged, %LOCALAPPDATA% writes land in the package's LocalCache,
    /// and the path the environment variable gives is not where the files
    /// are. Getting this wrong is not visible as a crash: the settings
    /// page shows a plausible path and the button opens nothing, which is
    /// exactly how it was reported.
    #[test]
    fn a_packaged_path_points_into_the_package_cache() {
        let local = std::path::Path::new("C:/Users/sam/AppData/Local");
        let mapped = super::redirected_local(&local.join("GTerminal"), local, "Gus.GTerminal_hbnb")
            .expect("a path under LOCALAPPDATA maps");
        assert_eq!(
            mapped,
            local
                .join("Packages")
                .join("Gus.GTerminal_hbnb")
                .join("LocalCache")
                .join("Local")
                .join("GTerminal")
        );
    }

    /// Anything not under %LOCALAPPDATA% is not redirected, and must not
    /// be rewritten as though it were - that would invent a path for a
    /// folder which is exactly where it says it is.
    #[test]
    fn a_path_outside_localappdata_is_left_alone() {
        let local = std::path::Path::new("C:/Users/sam/AppData/Local");
        assert!(
            super::redirected_local(std::path::Path::new("D:/elsewhere/GTerminal"), local, "fam")
                .is_none()
        );
    }

    /// Deeper paths redirect the same way, keeping their tail: the logs
    /// folder is one level below the state directory.
    #[test]
    fn nested_paths_keep_their_tail() {
        let local = std::path::Path::new("C:/Users/sam/AppData/Local");
        let mapped = super::redirected_local(&local.join("GTerminal").join("logs"), local, "fam")
            .expect("maps");
        assert!(
            mapped.ends_with(std::path::Path::new("GTerminal").join("logs")),
            "{mapped:?}"
        );
        assert!(mapped.to_string_lossy().contains("LocalCache"), "{mapped:?}");
    }

    /// An empty directory is not where the logs are. The first version of
    /// this created the redirected folder and then returned it because it
    /// now existed - which points the button at an empty folder on every
    /// packaged install, and is how a fix became worse than the bug.
    #[test]
    fn an_empty_directory_does_not_count_as_state() {
        let tmp = std::env::temp_dir().join("gterm-logs-empty-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("make it");
        assert!(!super::has_state(&tmp), "an empty folder holds no state");
        std::fs::write(tmp.join("daemon.port"), "1234").expect("write");
        assert!(super::has_state(&tmp), "a folder with a file in it does");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_missing_directory_holds_no_state() {
        assert!(!super::has_state(std::path::Path::new(
            "C:/nowhere/in/particular/gterminal"
        )));
    }

    /// The version the code reports has to be the version that ships.
    /// These were two different numbers - Cargo.toml said 0.2.0 while
    /// the app shipped as 0.12.0 - and nothing caught it because
    /// nothing compared them. The daemon announced the wrong one over
    /// the wire and named its own binary after it.
    #[test]
    fn the_reported_version_is_the_one_that_ships() {
        let conf = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"),
        )
        .expect("read tauri.conf.json");
        let shipped = conf
            .split(r#""version""#)
            .nth(1)
            .and_then(|rest| rest.split('"').nth(1))
            .expect("a version in tauri.conf.json");
        assert_eq!(
            env!("GTERMINAL_VERSION"),
            shipped,
            "the version compiled in must be the version that ships"
        );
    }

    /// Once the window is hidden the tray is the only place left to ask
    /// how to get it back, so the key it names has to be the key people
    /// see on their keyboard — not the accelerator spelling.
    #[test]
    fn hotkeys_are_spelled_for_humans() {
        assert_eq!(pretty_hotkey("Alt+Space"), "Alt+Space");
        assert_eq!(pretty_hotkey("Control+Backquote"), "Ctrl+`");
        assert_eq!(pretty_hotkey("Control+Shift+Backquote"), "Ctrl+Shift+`");
        assert_eq!(pretty_hotkey("Super+Backquote"), "Win+`");
        assert_eq!(pretty_hotkey("Control+Alt+T"), "Ctrl+Alt+T");
        assert_eq!(pretty_hotkey("F12"), "F12");
        assert_eq!(pretty_hotkey("Alt+BracketLeft"), "Alt+[");
        assert_eq!(pretty_hotkey("Control+Minus"), "Ctrl+-");
    }

    /// "Control" is a substring of nothing else here, but "Quote" is a
    /// substring of "Backquote" — replacing in the wrong order turns
    /// Backquote into Back'.
    /// The stem is joined onto the history directory and opened. It comes
    /// from the window, so this is the check standing between "read a
    /// transcript" and "read any file on the disk".
    #[test]
    fn a_transcript_stem_cannot_leave_the_history_directory() {
        use super::valid_stem;
        assert!(valid_stem("1787950774566-1"));
        assert!(valid_stem("42"));

        // Every shape of "somewhere else" worth trying.
        assert!(!valid_stem(""));
        assert!(!valid_stem(".."));
        assert!(!valid_stem("../config"));
        assert!(!valid_stem("..\\config"));
        assert!(!valid_stem("\\..\\config.json"));
        assert!(!valid_stem("C:\\Windows\\System32\\config\\SAM"));
        assert!(!valid_stem("/etc/passwd"));
        assert!(!valid_stem("\\\\server\\share\\file"));
        assert!(!valid_stem("1787-1.log"));
        // A trailing NUL is the classic way to end a path early.
        assert!(!valid_stem("1787-1\0"));
        // Digits that are not ASCII digits: is_numeric would accept these,
        // and they are not what a stem is made of.
        assert!(!valid_stem("\u{0661}\u{0662}"));
    }

    #[test]
    fn backquote_survives_the_quote_rule() {
        assert_eq!(pretty_hotkey("Alt+Backquote"), "Alt+`");
        assert_eq!(pretty_hotkey("Alt+Quote"), "Alt+'");
    }
}
