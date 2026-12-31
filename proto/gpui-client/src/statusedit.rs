//! The status bar's three list editors, as the app's settings page has
//! them: Items (which items, in what order), Performance counters (PDH
//! paths, with a browser for them) and Command items (a PowerShell
//! command's first line, on its own timer). Each change is a new config,
//! written at once, as the app's saveConfig after each one.

use serde_json::{json, Value};

/// The app's STATUS_BUILTINS, in its order: id and the label its Items
/// list shows.
pub const BUILTINS: &[(&str, &str)] = &[
    ("shellpid", "Shell PID"),
    ("nowplaying", "Now playing"),
    ("weather", "Weather"),
    ("aqi", "Air quality"),
    ("claude", "Claude Code"),
    ("clock", "Clock"),
    ("cpu", "CPU"),
    ("mem", "Memory"),
    ("diskio", "Disk I/O"),
    ("disk", "Disk free"),
    ("battery", "Battery"),
    ("uptime", "Uptime"),
    ("fps", "Frame rate"),
    ("gpu", "GPU"),
    ("net", "Network"),
    ("remote", "Remote session"),
    ("input", "Input delay"),
    ("procs", "Processes"),
    ("sessions", "Sessions"),
];

/// A counter's formats, as the app's select offers them.
pub const FORMATS: &[(&str, &str)] = &[("raw", "Number"), ("int", "Integer"), ("pct", "Percent"), ("bytes", "Bytes"), ("rate", "Bytes/s")];

/// What an item can be: the built-ins, then each counter and command
/// defined below them, so a new one shows up here at once.
pub fn choices(config: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = BUILTINS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    for p in config["status_perf"].as_array().into_iter().flatten() {
        let label = if text(p, "label").is_empty() { text(p, "path") } else { text(p, "label") };
        out.push((text(p, "id"), format!("{label} (counter)")));
    }
    for c in config["status_custom"].as_array().into_iter().flatten() {
        let label = if text(c, "label").is_empty() { text(c, "command") } else { text(c, "label") };
        out.push((text(c, "id"), format!("{label} (command)")));
    }
    out
}

fn with_items(config: &Value, items: Vec<String>) -> Value {
    let mut c = config.clone();
    c["status_items"] = json!(items);
    c
}

/// Item i becomes id.
pub fn set_item(config: &Value, i: usize, id: &str) -> Value {
    let mut items = crate::status::item_ids(config);
    if let Some(slot) = items.get_mut(i) {
        *slot = id.to_string();
    }
    with_items(config, items)
}

/// An item moved along the bar; past either end it stays, as the app's ↑ on
/// the first and ↓ on the last do nothing.
pub fn move_item(config: &Value, from: usize, to: isize) -> Value {
    let mut items = crate::status::item_ids(config);
    if to < 0 || to as usize >= items.len() || from >= items.len() {
        return config.clone();
    }
    let moved = items.remove(from);
    items.insert(to as usize, moved);
    with_items(config, items)
}

pub fn remove_item(config: &Value, i: usize) -> Value {
    let mut items = crate::status::item_ids(config);
    if i < items.len() {
        items.remove(i);
    }
    with_items(config, items)
}

/// "+ Add item": the first choice, as the app's.
pub fn add_item(config: &Value) -> Value {
    let mut items = crate::status::item_ids(config);
    items.push(BUILTINS[0].0.to_string());
    with_items(config, items)
}

/// An id for a new counter or command: its kind and the time, in base 36,
/// as the app's `perf-${Date.now().toString(36)}`.
pub fn new_id(kind: &str, ms: u128) -> String {
    let mut n = ms;
    let mut digits = Vec::new();
    loop {
        digits.push(std::char::from_digit((n % 36) as u32, 36).unwrap());
        n /= 36;
        if n == 0 {
            break;
        }
    }
    digits.reverse();
    format!("{kind}-{}", digits.into_iter().collect::<String>())
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or_default()
}

/// A list of counters or commands with one changed; an empty list goes,
/// as the app's `= undefined`.
fn with_list(config: &Value, key: &str, list: Vec<Value>) -> Value {
    let mut c = config.clone();
    if list.is_empty() {
        if let Some(o) = c.as_object_mut() {
            o.remove(key);
        }
    } else {
        c[key] = Value::Array(list);
    }
    c
}

fn list(config: &Value, key: &str) -> Vec<Value> {
    config[key].as_array().cloned().unwrap_or_default()
}

/// A field of counter or command i, typed or picked.
pub fn set_field(config: &Value, key: &str, i: usize, field: &str, value: &str) -> Value {
    let mut l = list(config, key);
    let Some(entry) = l.get_mut(i) else { return config.clone() };
    entry[field] = if field == "interval_s" {
        json!(value.trim().parse::<i64>().unwrap_or(10).clamp(2, 3600))
    } else {
        json!(value)
    };
    with_list(config, key, l)
}

/// ✕ on a counter or command: it goes, and from the bar with it.
pub fn remove_entry(config: &Value, key: &str, i: usize) -> Value {
    let mut l = list(config, key);
    if i >= l.len() {
        return config.clone();
    }
    let gone = l.remove(i);
    let id = gone["id"].as_str().unwrap_or_default();
    let items: Vec<String> = crate::status::item_ids(config).into_iter().filter(|x| x != id).collect();
    with_list(&with_items(config, items), key, l)
}

/// The browser's "Add to status bar": the counter, labelled with the
/// counter's name to its first slash and 18 characters at most, and on
/// the bar.
pub fn add_counter(config: &Value, path: &str, counter: &str) -> Value {
    let id = new_id("perf", now_ms());
    let label: String = counter.split('/').next().unwrap_or_default().trim().chars().take(18).collect();
    let mut l = list(config, "status_perf");
    l.push(json!({"id": id, "label": label, "path": path, "format": "raw"}));
    let mut items = crate::status::item_ids(config);
    items.push(id);
    with_list(&with_items(config, items), "status_perf", l)
}

/// "+ Add command": the current branch, every 10 s, as the app's.
pub fn add_command(config: &Value) -> Value {
    let id = new_id("cmd", now_ms());
    let mut l = list(config, "status_custom");
    l.push(json!({"id": id, "label": "branch", "command": "git branch --show-current", "interval_s": 10}));
    let mut items = crate::status::item_ids(config);
    items.push(id);
    with_list(&with_items(config, items), "status_custom", l)
}

/// The path the browser builds: \Object(Instance)\Counter, or without the
/// instance for an object that has none.
pub fn compose_path(object: &str, instance: &str, counter: &str) -> String {
    if object.is_empty() || counter.is_empty() {
        String::new()
    } else if instance.is_empty() {
        format!("\\{object}\\{counter}")
    } else {
        format!("\\{object}({instance})\\{counter}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_move_and_go_as_the_apps() {
        let c = json!({"status_items": ["clock", "cpu", "mem"]});
        assert_eq!(move_item(&c, 0, 1)["status_items"], json!(["cpu", "clock", "mem"]));
        assert_eq!(move_item(&c, 0, -1), c, "↑ on the first does nothing");
        assert_eq!(move_item(&c, 2, 3), c, "↓ on the last does nothing");
        assert_eq!(remove_item(&c, 1)["status_items"], json!(["clock", "mem"]));
        assert_eq!(set_item(&c, 2, "gpu")["status_items"], json!(["clock", "cpu", "gpu"]));
        assert_eq!(add_item(&c)["status_items"], json!(["clock", "cpu", "mem", "shellpid"]));
        // With none set, the app's default four.
        assert_eq!(add_item(&json!({}))["status_items"], json!(["clock", "cpu", "mem", "diskio", "shellpid"]));
    }

    #[test]
    fn counters_and_commands_are_items_too() {
        let c = add_counter(&json!({"status_items": ["clock"]}), "\\Processor(_Total)\\% Processor Time", "% Processor Time");
        let p = &c["status_perf"][0];
        assert!(p["id"].as_str().unwrap().starts_with("perf-"));
        assert_eq!(p["label"], "% Processor Time");
        assert_eq!(p["format"], "raw");
        assert_eq!(c["status_items"][1], p["id"]);
        assert!(choices(&c).iter().any(|(id, l)| *id == p["id"] && l == "% Processor Time (counter)"));
        let c = add_command(&c);
        let cmd = c["status_custom"][0].clone();
        assert_eq!(cmd["command"], "git branch --show-current");
        assert_eq!(cmd["interval_s"], 10);
        assert!(choices(&c).iter().any(|(id, l)| *id == cmd["id"] && l == "branch (command)"));
        // ✕ takes it off the bar, and an empty list goes.
        let c = remove_entry(&c, "status_perf", 0);
        assert!(c.get("status_perf").is_none());
        assert_eq!(c["status_items"].as_array().unwrap().len(), 2);
        let c = set_field(&c, "status_custom", 0, "interval_s", "1");
        assert_eq!(c["status_custom"][0]["interval_s"], 2, "at least 2 s, as the app's number field");
        let c = set_field(&c, "status_custom", 0, "label", "git");
        assert!(choices(&c).iter().any(|(_, l)| l == "git (command)"));
    }

    #[test]
    fn the_label_is_the_counters_to_its_slash() {
        let c = add_counter(&json!({}), "\\X\\Y", "Disk Reads/sec and a long tail");
        assert_eq!(c["status_perf"][0]["label"], "Disk Reads");
        assert_eq!(compose_path("Processor", "_Total", "% Idle Time"), "\\Processor(_Total)\\% Idle Time");
        assert_eq!(compose_path("Memory", "", "Available MBytes"), "\\Memory\\Available MBytes");
        assert_eq!(compose_path("Memory", "", ""), "");
        assert_eq!(new_id("perf", 35), "perf-z");
        assert_eq!(new_id("perf", 36), "perf-10");
    }
}
