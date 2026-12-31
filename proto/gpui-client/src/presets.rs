//! Templates and workspaces, as the app's settings edit them (main.ts:
//! renderTemplates, renderWorkspaces): named presets for a new tab, and
//! named sets of them that `--workspace "name"` opens together.
//!
//! Each change is made to the config as it is on disk and handed back to be
//! written, so what settings shows is always what the next window reads.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Mutex;

/// A key for a field that is one of many (the third template's folder):
/// settings keeps what it edits as `&'static str`, so each such key is
/// made once and kept.
pub fn key(s: String) -> &'static str {
    static KEYS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut all = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let set = all.get_or_insert_with(HashSet::new);
    if let Some(k) = set.get(s.as_str()) {
        return k;
    }
    let k: &'static str = Box::leak(s.into_boxed_str());
    set.insert(k);
    k
}

fn list<'a>(c: &'a mut Value, what: &str) -> &'a mut Vec<Value> {
    if !c[what].is_array() {
        c[what] = json!([]);
    }
    c[what].as_array_mut().expect("just made an array")
}

/// An empty list goes, as the app sets it to undefined.
fn tidy(c: &mut Value, what: &str) {
    if c[what].as_array().is_some_and(|a| a.is_empty()) {
        if let Some(o) = c.as_object_mut() {
            o.remove(what);
        }
    }
}

/// "+ Add template": "Template N", N one more than there are.
pub fn add_template(c: &Value) -> Value {
    let mut c = c.clone();
    let n = list(&mut c, "templates").len() + 1;
    list(&mut c, "templates").push(json!({"name": format!("Template {n}")}));
    c
}

pub fn remove_template(c: &Value, i: usize) -> Value {
    let mut c = c.clone();
    let l = list(&mut c, "templates");
    if i < l.len() {
        l.remove(i);
    }
    tidy(&mut c, "templates");
    c
}

/// One field of a template, as typed: the name as it is; a blank folder,
/// title or command removed (the command trimmed first); the shell's
/// "auto" removed, which is the default shell.
pub fn set_template(c: &Value, i: usize, field: &str, v: &str) -> Value {
    let mut c = c.clone();
    let Some(t) = list(&mut c, "templates").get_mut(i).and_then(Value::as_object_mut) else { return c };
    let v = if field == "command" { v.trim() } else { v };
    let gone = match field {
        "name" => false,
        "shell" => v == "auto" || v.is_empty(),
        _ => v.is_empty(),
    };
    if gone {
        t.remove(field);
    } else {
        t.insert(field.to_string(), json!(v));
    }
    c
}

/// "+ Add workspace": "Workspace N", with no templates yet.
pub fn add_workspace(c: &Value) -> Value {
    let mut c = c.clone();
    let n = list(&mut c, "workspaces").len() + 1;
    list(&mut c, "workspaces").push(json!({"name": format!("Workspace {n}"), "templates": []}));
    c
}

pub fn remove_workspace(c: &Value, i: usize) -> Value {
    let mut c = c.clone();
    let l = list(&mut c, "workspaces");
    if i < l.len() {
        l.remove(i);
    }
    tidy(&mut c, "workspaces");
    c
}

/// A workspace's name as typed, or its templates from "a, b": split at
/// commas, trimmed, blanks dropped.
pub fn set_workspace(c: &Value, i: usize, field: &str, v: &str) -> Value {
    let mut c = c.clone();
    let Some(w) = list(&mut c, "workspaces").get_mut(i).and_then(Value::as_object_mut) else { return c };
    match field {
        "templates" => {
            let names: Vec<Value> = v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| json!(s)).collect();
            w.insert("templates".into(), Value::Array(names));
        }
        _ => {
            w.insert("name".into(), json!(v));
        }
    }
    c
}

/// A workspace's templates as its field shows them.
pub fn templates_text(w: &Value) -> String {
    w["templates"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
}

/// "Copy cmd": the command line a shortcut's Target takes.
pub fn shortcut_command(exe: &str, name: &str) -> String {
    format!("\"{exe}\" --workspace \"{name}\"")
}

/// "Save shortcut…": the PowerShell that writes the .lnk, as the app's
/// create_shortcut. The values sit in single-quoted strings, where the one
/// metacharacter is the quote itself, doubled; the name loses any double
/// quote, which would end the argument.
pub fn shortcut_script(path: &str, exe: &str, workspace: &str) -> String {
    let esc = |s: &str| s.replace('\'', "''");
    format!(
        "$ws = New-Object -ComObject WScript.Shell; $s = $ws.CreateShortcut('{}'); $s.TargetPath = '{}'; $s.Arguments = '--workspace \"{}\"'; $s.IconLocation = '{},0'; $s.Save()",
        esc(path),
        esc(exe),
        esc(workspace).replace('"', ""),
        esc(exe)
    )
}

/// Write it, as the app does, through Windows PowerShell with no window.
pub fn create_shortcut(path: &str, workspace: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.to_string_lossy().into_owned();
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &shortcut_script(path, &exe, workspace)])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_edited_as_the_apps() {
        let c = add_template(&json!({"x": 1}));
        assert_eq!(c["templates"], json!([{"name": "Template 1"}]));
        let c = add_template(&c);
        assert_eq!(c["templates"][1]["name"], "Template 2");
        let c = set_template(&c, 0, "cwd", "C:\\src");
        let c = set_template(&c, 0, "command", "  npm run dev  ");
        let c = set_template(&c, 0, "shell", "pwsh");
        assert_eq!(c["templates"][0], json!({"name": "Template 1", "cwd": "C:\\src", "command": "npm run dev", "shell": "pwsh"}));
        let c = set_template(&c, 0, "cwd", "");
        let c = set_template(&c, 0, "shell", "auto");
        let c = set_template(&c, 0, "command", "   ");
        assert_eq!(c["templates"][0], json!({"name": "Template 1"}), "blank folder, auto shell and a blank command go");
        let c = set_template(&c, 0, "name", "");
        assert_eq!(c["templates"][0]["name"], "", "a name is kept as typed");
        let c = remove_template(&remove_template(&c, 0), 0);
        assert!(c.get("templates").is_none(), "the last one gone takes the list");
        assert_eq!(c["x"], 1);
    }

    #[test]
    fn workspaces_are_edited_as_the_apps() {
        let c = add_workspace(&json!({}));
        assert_eq!(c["workspaces"], json!([{"name": "Workspace 1", "templates": []}]));
        let c = set_workspace(&c, 0, "templates", " api, ,web ,");
        assert_eq!(c["workspaces"][0]["templates"], json!(["api", "web"]));
        assert_eq!(templates_text(&c["workspaces"][0]), "api, web");
        let c = set_workspace(&c, 0, "name", "dev");
        assert_eq!(c["workspaces"][0]["name"], "dev");
        assert!(remove_workspace(&c, 0).get("workspaces").is_none());
        assert_eq!(shortcut_command("C:\\a\\g.exe", "dev"), "\"C:\\a\\g.exe\" --workspace \"dev\"");
    }

    #[test]
    fn the_shortcut_is_the_apps() {
        let s = shortcut_script("C:\\it's\\dev.lnk", "C:\\g.exe", "my \"dev\" o'clock");
        assert!(s.contains("CreateShortcut('C:\\it''s\\dev.lnk')"), "{s}");
        assert!(s.contains("$s.Arguments = '--workspace \"my dev o''clock\"'"), "{s}");
        assert!(s.contains("$s.IconLocation = 'C:\\g.exe,0'"));
    }

    #[test]
    fn keys_are_made_once() {
        let a = key("tpl:0:name".into());
        let b = key("tpl:0:name".into());
        assert!(std::ptr::eq(a, b));
    }
}
