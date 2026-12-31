//! Tab badges, as the app's: up to three per session, short text or an
//! emoji, in place of the shell's own badge (main.ts customBadges,
//! openBadgePicker). Kept by session id, so they outlive restarts.

use std::collections::HashMap;
use std::path::Path;

/// The picker's choices and the words that find them, as the app's
/// BADGE_CHOICES (generated from main.ts; tests below hold the count).
pub const CHOICES: &[(&str, &str)] = &[
    ("🚀", "rocket deploy ship release"),
    ("🔥", "fire hot urgent"),
    ("🐛", "bug debug fix"),
    ("🧪", "test lab experiment"),
    ("📦", "package box npm build bundle"),
    ("🗄️", "database db storage sql"),
    ("🌐", "web globe network http site"),
    ("📝", "docs notes writing readme"),
    ("🔑", "key auth secret token login"),
    ("🔒", "lock secure private"),
    ("☁️", "cloud aws azure gcp"),
    ("🤖", "ai bot robot claude agent"),
    ("⚙️", "gear config settings setup"),
    ("🧰", "tools toolbox utils"),
    ("🎮", "game gaming play"),
    ("🎵", "music audio sound"),
    ("💰", "money billing finance pay"),
    ("📊", "chart data analytics metrics"),
    ("⚠️", "warning alert caution danger"),
    ("⭐", "star favorite important"),
    ("🏠", "home personal"),
    ("💼", "work office job"),
    ("🔬", "research science"),
    ("🎨", "design art ui frontend"),
    ("🐳", "docker whale container"),
    ("🐙", "github git octopus repo"),
    ("⚡", "fast perf lightning power"),
    ("🧠", "brain ml model think"),
    ("📡", "server antenna remote ssh"),
    ("🖥️", "desktop machine computer"),
    ("🔧", "wrench fix repair maintain"),
    ("🚧", "wip construction progress"),
    ("❤️", "heart love"),
    ("⏰", "clock timer cron schedule"),
    ("📁", "folder files"),
    ("🍕", "pizza food lunch"),
    ("🐍", "python py snake django flask"),
    ("🦀", "rust cargo crab crates"),
    ("🐹", "go golang gopher"),
    ("☕", "java jvm kotlin gradle maven coffee"),
    ("🐘", "php postgres postgresql elephant"),
    ("🐬", "mysql mariadb dolphin"),
    ("🍃", "mongo mongodb spring leaf"),
    ("💎", "ruby rails gem"),
    ("🌙", "lua moon night"),
    ("🦕", "deno dino dinosaur"),
    ("📜", "script shell bash logs scroll"),
    ("🔴", "prod production live red danger"),
    ("🟠", "canary orange rollout"),
    ("🟡", "staging stage yellow preprod"),
    ("🟢", "dev development green local ok"),
    ("🔵", "preview blue sandbox"),
    ("🟣", "purple qa scratch"),
    ("✅", "pass done green ok success finished"),
    ("❌", "fail failed broken red error"),
    ("▶️", "run running start play"),
    ("⏸️", "paused hold pause waiting"),
    ("⏹️", "stopped stop halted"),
    ("🔄", "sync watch refresh loop reload"),
    ("⏳", "waiting slow pending long"),
    ("🛑", "blocked halt stop do-not"),
    ("🚦", "ci gate status pipeline checks"),
    ("🌿", "branch feature checkout"),
    ("🔀", "merge pr pull-request rebase"),
    ("🏷️", "tag label release version"),
    ("🍒", "cherry cherry-pick pick"),
    ("📌", "pin pinned keep sticky"),
    ("🪝", "hook webhook trigger"),
    ("🛡️", "security firewall waf defend audit"),
    ("🧯", "incident firefighting outage oncall"),
    ("🚑", "hotfix urgent emergency incident"),
    ("🩹", "patch bandaid quickfix workaround"),
    ("🔭", "observability monitoring telescope tracing"),
    ("📈", "up growth metrics improving"),
    ("📉", "down regression drop slower"),
    ("🧱", "infra bricks platform foundation"),
    ("🏗️", "build scaffold infra provisioning"),
    ("💾", "save disk backup dump"),
    ("🗃️", "archive index catalogue records"),
    ("📤", "upload push publish deploy out"),
    ("📥", "download pull fetch inbox in"),
    ("🔗", "link integration api connect"),
    ("🧊", "cache frozen cold pinned-version"),
    ("🔋", "power battery energy capacity"),
    ("🛰️", "satellite remote edge telemetry"),
    ("🎯", "target goal focus objective"),
    ("🧭", "explore navigate direction spike"),
    ("🏆", "win shipped success done"),
    ("🎓", "learning tutorial study course"),
    ("🌱", "new seed start init greenfield"),
    ("🧹", "cleanup tidy refactor chore"),
    ("🗑️", "trash delete remove prune"),
    ("🔍", "search find grep inspect logs"),
    ("💬", "chat comment slack discuss"),
    ("📧", "mail email smtp inbox"),
    ("🔔", "notify alert bell reminder"),
    ("📅", "calendar schedule plan sprint"),
    ("🧾", "invoice receipt billing usage"),
    ("⏱️", "benchmark timing stopwatch perf"),
    ("🧮", "compute math calculation numbers"),
    ("🧩", "plugin extension addon piece"),
    ("🧵", "thread concurrency async parallel"),
    ("🕸️", "scrape spider crawler web"),
    ("📱", "mobile ios android phone app"),
    ("🍎", "apple mac macos darwin"),
    ("🪟", "windows win msix winget"),
    ("🐧", "linux tux penguin wsl ubuntu"),
    ("🖨️", "print printer output"),
    ("🦆", "duck rubber-duck debugging"),
    ("🧙", "magic wizard script clever"),
    ("👻", "ghost hidden spooky forgotten"),
    ("🎬", "video render film capture"),
    ("📸", "screenshot photo capture"),
    ("🌊", "stream flow wave pipeline"),
    ("🌈", "rainbow colour pride"),
    ("🍺", "beer friday done celebrate"),
    ("🐱", "cat pet kitty"),
];

pub const MAX: usize = 3;

/// The app keeps the first four UTF-16 units of what was typed
/// (`v.slice(0, 4)`); a character is not split here as JavaScript can.
pub fn clip(v: &str) -> String {
    let mut out = String::new();
    let mut units = 0;
    for c in v.chars() {
        units += c.len_utf16();
        if units > 4 {
            break;
        }
        out.push(c);
    }
    out
}

/// Add a badge, as the app's addBadge: clipped, never twice, at most three.
pub fn add(list: &mut Vec<String>, v: &str) -> bool {
    let v = clip(v);
    if v.is_empty() || list.contains(&v) || list.len() >= MAX {
        return false;
    }
    list.push(v);
    true
}

/// The choices a search leaves: the words contain it, as keys.includes(q).
pub fn matching(q: &str) -> Vec<(&'static str, &'static str)> {
    let q = q.trim().to_lowercase();
    CHOICES.iter().copied().filter(|(_, keys)| q.is_empty() || keys.contains(q.as_str())).collect()
}

pub fn load(path: &Path) -> HashMap<u32, Vec<String>> {
    let Ok(text) = std::fs::read_to_string(path) else { return HashMap::new() };
    // Older single-string entries become one-element lists, as the app's.
    let Ok(raw) = serde_json::from_str::<HashMap<String, serde_json::Value>>(&text) else { return HashMap::new() };
    raw.into_iter()
        .filter_map(|(k, v)| {
            let id = k.parse().ok()?;
            let list: Vec<String> = match v {
                serde_json::Value::String(s) => vec![s],
                serde_json::Value::Array(a) => a.into_iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                _ => return None,
            };
            let list: Vec<String> = list.into_iter().filter(|s| !s.is_empty()).take(MAX).collect();
            (!list.is_empty()).then_some((id, list))
        })
        .collect()
}

pub fn save(path: &Path, all: &HashMap<u32, Vec<String>>) {
    let m: HashMap<String, &Vec<String>> = all.iter().map(|(k, v)| (k.to_string(), v)).collect();
    let _ = std::fs::write(path, serde_json::to_string(&m).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_list_whole() {
        let ts = include_str!("../../../src/main.ts");
        let start = ts.find("const BADGE_CHOICES").expect("main.ts still has BADGE_CHOICES");
        let end = start + ts[start..].find("\n];").expect("its end");
        let count = ts[start..end].matches("[\"").count();
        assert_eq!(CHOICES.len(), count, "BADGE_CHOICES changed in main.ts: regenerate");
        for (e, k) in CHOICES {
            assert!(ts[start..end].contains(&format!("[\"{e}\", \"{k}\"]")), "{e} {k}");
        }
    }

    #[test]
    fn three_at_most_and_never_twice() {
        let mut l = Vec::new();
        assert!(add(&mut l, "🦆"));
        assert!(!add(&mut l, "🦆"));
        assert!(add(&mut l, "api"));
        assert!(add(&mut l, "🐱"));
        assert!(!add(&mut l, "x"));
        assert_eq!(l, ["🦆", "api", "🐱"]);
    }

    #[test]
    fn typed_text_keeps_four_units() {
        assert_eq!(clip("backend"), "back");
        assert_eq!(clip("🦆🦆🦆"), "🦆🦆");
        assert_eq!(clip("🗑️x"), "🗑️x");
        let mut l = Vec::new();
        assert!(!add(&mut l, ""));
    }

    #[test]
    fn search_is_by_its_words() {
        assert!(matching("duck").iter().any(|(e, _)| *e == "🦆"));
        assert!(matching("").len() == CHOICES.len());
        assert!(matching("zzzz-nothing").is_empty());
    }

    #[test]
    fn old_single_entries_load_as_lists() {
        let dir = std::env::temp_dir().join(format!("gt-badges-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("b.json");
        std::fs::write(&p, r#"{"3":"🦆","4":["a","b","c","d"],"x":"no","5":[]}"#).unwrap();
        let m = load(&p);
        assert_eq!(m[&3], ["🦆"]);
        assert_eq!(m[&4], ["a", "b", "c"]);
        assert!(!m.contains_key(&5));
        save(&p, &m);
        assert_eq!(load(&p), m);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
