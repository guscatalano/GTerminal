//! What a tab is called when nobody has named it: the app's src/titles.ts,
//! ported with every case of tests/titles.mjs.

use regex::Regex;
use std::sync::OnceLock;

fn shells() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^(pwsh|powershell|cmd|conhost|wsl|bash)$").unwrap())
}

/// Titles a shell sets for itself that say nothing a user wants on a tab:
/// its own name, or the path it is sitting in.
fn boring() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)^(Administrator:\s*)?([A-Za-z]:\\[^|—-]*\\)?(pwsh|powershell|cmd)(\.exe)?$|^Windows PowerShell$|^Command Prompt$|^[A-Za-z]:\\\S*$").unwrap()
    })
}

pub fn is_boring(title: &str) -> bool {
    boring().is_match(title)
}

/// The spinner and status marks coding agents put in front of their title
/// (Claude Code's ✳ and ◐, Braille spinners), as the app's stripSpinner.
/// A title that is nothing but marks is kept.
pub fn strip_spinner(title: &str) -> &str {
    let is_mark = |c: char| matches!(c, '\u{2800}'..='\u{28FF}' | '\u{25D0}'..='\u{25D3}' | '\u{2722}' | '\u{2733}' | '\u{2736}' | '\u{273B}' | '\u{273D}' | '\u{00B7}' | '\u{23FA}');
    let rest = title.trim_start_matches(is_mark);
    if rest.len() == title.len() {
        return title;
    }
    let rest = rest.trim_start();
    if rest.is_empty() { title } else { rest }
}

pub struct Inputs<'a> {
    pub cwd: &'a str,
    pub running: &'a [String],
    pub shell_title: &'a str,
    pub shell_name: &'a str,
    pub mode: &'a str,
    pub template: Option<&'a str>,
}

#[derive(Debug, PartialEq)]
pub struct Title {
    pub text: String,
    pub from_cwd: bool,
}

pub fn cwd_parts(cwd: &str) -> Vec<&str> {
    cwd.trim_end_matches(['\\', '/']).split(['\\', '/']).filter(|p| !p.is_empty()).collect()
}

/// C:\Users\<name> exactly: its leaf is the username, no label at all.
pub fn is_home_dir(parts: &[&str]) -> bool {
    parts.len() == 3 && parts[1].eq_ignore_ascii_case("users")
}

/// The first running process that is not itself a shell.
/// A shell, rather than a program running in one (the app's SHELLS).
pub fn is_shell(name: &str) -> bool {
    shells().is_match(name)
}

pub fn running_program(running: &[String]) -> Option<&str> {
    running.iter().map(String::as_str).find(|n| !shells().is_match(n))
}

/// The app's shellDisplayName, from the daemon's shell kind.
pub fn shell_name(kind: &str) -> &'static str {
    match kind {
        "cmd" => "Command Prompt",
        "wsl" => "WSL",
        "powershell" => "Windows PowerShell",
        _ => "PowerShell",
    }
}

pub fn auto_title(i: &Inputs) -> Title {
    let parts = cwd_parts(i.cwd);
    let tail = parts.last().copied();
    let home = is_home_dir(&parts);
    let prog = running_program(i.running);
    let shell_title = strip_spinner(i.shell_title);
    let interesting = if !shell_title.is_empty() && !is_boring(shell_title) { shell_title } else { "" };
    let shell = || Title { text: i.shell_name.to_string(), from_cwd: false };
    let dir_label = || match tail {
        Some(t) if !home => Title { text: t.to_string(), from_cwd: true },
        _ => shell(),
    };
    match i.mode {
        "dir" => dir_label(),
        "program" => Title { text: prog.unwrap_or(i.shell_name).to_string(), from_cwd: false },
        "shelltitle" if !interesting.is_empty() => Title { text: interesting.to_string(), from_cwd: false },
        "shelltitle" => dir_label(),
        "custom" => {
            let folder = match tail {
                Some(t) if !home => t,
                _ => "",
            };
            let parent = if parts.len() >= 2 { parts[parts.len() - 2] } else { "" };
            let field = |k: &str| match k {
                "program" => prog.unwrap_or(""),
                "folder" => folder,
                "parent" => parent,
                "path" => i.cwd,
                "shell" => i.shell_name,
                "title" => interesting,
                _ => "",
            };
            let filled = Regex::new(r"\{(\w+)\}").unwrap().replace_all(i.template.unwrap_or("{program} · {folder}"), |c: &regex::Captures| field(&c[1]).to_string());
            let joined = filled.split('·').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ");
            if joined.is_empty() { shell() } else { Title { text: joined.chars().take(60).collect(), from_cwd: false } }
        }
        // smart: the shell's own title if it said anything useful, else
        // what is running and where, else just where.
        _ => {
            if !interesting.is_empty() {
                return Title { text: interesting.to_string(), from_cwd: false };
            }
            if let Some(p) = prog {
                let text = match tail {
                    Some(t) if !home => format!("{p} · {t}"),
                    _ => p.to_string(),
                };
                return Title { text, from_cwd: false };
            }
            dir_label()
        }
    }
}

/// One tab's name, for telling identical ones apart: the name, whether
/// it came from the folder (only then does the folder above it help), that
/// folder above, and the tab's place in the strip.
pub struct Label<'a> {
    pub id: u32,
    pub text: &'a str,
    pub from_cwd: bool,
    pub parent: &'a str,
    pub order: usize,
}

/// The app's recomputeLabels: names shared by several tabs are told
/// apart. Folders that share a last part show the one above it
/// ("repos/app", "fork/app") when that tells every one apart; otherwise
/// they are numbered in strip order ("app", "app (2)").
pub fn disambiguate(all: &[Label]) -> std::collections::HashMap<u32, String> {
    let mut out = std::collections::HashMap::new();
    let mut groups: Vec<(&str, Vec<&Label>)> = Vec::new();
    for l in all {
        match groups.iter_mut().find(|(t, _)| *t == l.text) {
            Some((_, g)) => g.push(l),
            None => groups.push((l.text, vec![l])),
        }
    }
    for (text, mut members) in groups {
        if members.len() == 1 {
            out.insert(members[0].id, text.to_string());
            continue;
        }
        members.sort_by_key(|l| (l.order, l.id));
        let parents: Vec<&str> = members.iter().map(|l| if l.from_cwd { l.parent } else { "" }).collect();
        let distinct = parents.iter().all(|p| !p.is_empty()) && parents.iter().collect::<std::collections::HashSet<_>>().len() == parents.len();
        for (i, l) in members.iter().enumerate() {
            let name = if distinct {
                format!("{}/{text}", parents[i])
            } else if i == 0 {
                text.to_string()
            } else {
                format!("{text} ({})", i + 1)
            };
            out.insert(l.id, name);
        }
    }
    out
}

/// The folder above the last one: what tells "repos\app" from "fork\app".
pub fn parent_folder(cwd: &str) -> &str {
    let parts = cwd_parts(cwd);
    if parts.len() >= 2 {
        parts[parts.len() - 2]
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn identical_names_are_told_apart() {
        use super::{disambiguate, parent_folder, Label};
        let l = |id, text, from_cwd, parent, order| Label { id, text, from_cwd, parent, order };
        let m = disambiguate(&[l(1, "app", true, "repos", 0), l(2, "app", true, "fork", 1), l(3, "other", true, "x", 2)]);
        assert_eq!((m[&1].as_str(), m[&2].as_str(), m[&3].as_str()), ("repos/app", "fork/app", "other"));
        // Same parent too: numbered, in strip order.
        let m = disambiguate(&[l(5, "app", true, "repos", 1), l(4, "app", true, "repos", 0)]);
        assert_eq!((m[&4].as_str(), m[&5].as_str()), ("app", "app (2)"));
        // A name not from a folder (a program, a rename): numbered.
        let m = disambiguate(&[l(1, "vim", false, "a", 0), l(2, "vim", false, "b", 1), l(3, "vim", false, "c", 2)]);
        assert_eq!((m[&1].as_str(), m[&2].as_str(), m[&3].as_str()), ("vim", "vim (2)", "vim (3)"));
        assert_eq!(parent_folder("C:\\src\\repos\\app\\"), "repos");
        assert_eq!(parent_folder("C:\\"), "");
    }

    use super::*;

    #[test]
    fn agent_spinners_come_off_as_the_apps() {
        assert_eq!(strip_spinner("✳ Terminal That Never Closes"), "Terminal That Never Closes");
        assert_eq!(strip_spinner("◐ Claude Code"), "Claude Code");
        assert_eq!(strip_spinner("⠋ building"), "building");
        assert_eq!(strip_spinner("fix ✳ this"), "fix ✳ this");
        assert_eq!(strip_spinner("✳"), "✳");
        assert_eq!(strip_spinner("npm run dev"), "npm run dev");
        assert_eq!(t("C:\\repos\\app", &[], "✳ Claude Code", "PowerShell", "shelltitle", None).text, "Claude Code");
    }

    fn t(cwd: &str, running: &[&str], shell_title: &str, shell_name: &str, mode: &str, template: Option<&str>) -> Title {
        let running: Vec<String> = running.iter().map(|s| s.to_string()).collect();
        auto_title(&Inputs { cwd, running: &running, shell_title, shell_name, mode, template })
    }
    fn smart(cwd: &str, running: &[&str], title: &str) -> Title {
        t(cwd, running, title, "PowerShell", "smart", None)
    }
    fn title(text: &str, from_cwd: bool) -> Title {
        Title { text: text.into(), from_cwd }
    }
    const APP: &str = "C:\\repos\\app";

    #[test]
    fn paths() {
        assert_eq!(cwd_parts("C:\\repos\\app"), ["C:", "repos", "app"]);
        assert_eq!(cwd_parts("C:\\repos\\app\\"), ["C:", "repos", "app"], "a trailing slash is not a segment");
        assert_eq!(cwd_parts("C:/repos/app"), ["C:", "repos", "app"]);
        assert_eq!(cwd_parts("C:\\\\repos\\\\app"), ["C:", "repos", "app"], "doubled separators collapse");
        assert!(cwd_parts("").is_empty());
        assert!(is_home_dir(&["C:", "Users", "gus"]));
        assert!(is_home_dir(&["C:", "users", "gus"]));
        assert!(!is_home_dir(&["C:", "Users", "gus", "repos"]));
        assert!(!is_home_dir(&["C:", "Users"]));
    }

    #[test]
    fn which_process_counts_as_running() {
        let r = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(running_program(&r(&["pwsh"])), None);
        assert_eq!(running_program(&r(&["conhost", "powershell"])), None);
        assert_eq!(running_program(&r(&["pwsh", "node"])), Some("node"));
        assert_eq!(running_program(&r(&["pwsh", "node", "git"])), Some("node"));
        assert_eq!(running_program(&[]), None);
    }

    #[test]
    fn titles_a_shell_sets_for_itself() {
        for b in ["Windows PowerShell", "Command Prompt", "C:\\Windows\\System32\\cmd.exe", "Administrator: cmd.exe", "C:\\repos\\app"] {
            assert!(is_boring(b), "{b}");
        }
        assert!(!is_boring("npm run dev"));
        assert!(!is_boring("deploy — staging"));
    }

    #[test]
    fn smart_mode() {
        assert_eq!(smart(APP, &[], ""), title("app", true));
        assert_eq!(smart(APP, &["pwsh", "npm"], ""), title("npm · app", false));
        assert_eq!(smart(APP, &["pwsh", "npm"], "deploying"), title("deploying", false));
        assert_eq!(smart(APP, &[], "Windows PowerShell"), title("app", true));
        assert_eq!(smart("C:\\Users\\gus", &[], ""), title("PowerShell", false), "home falls back to the shell name");
        assert_eq!(smart("C:\\Users\\gus", &["pwsh", "vim"], ""), title("vim", false));
        assert_eq!(smart("", &[], ""), title("PowerShell", false));
        assert_eq!(t("", &[], "", "Command Prompt", "smart", None), title("Command Prompt", false));
        assert_ne!(smart(APP, &[], "").text, smart(APP, &["pwsh", "npm"], "").text, "idle and busy differ by design");
    }

    #[test]
    fn the_other_modes() {
        let m = |mode: &str, running: &[&str], st: &str| t(APP, running, st, "PowerShell", mode, None);
        assert_eq!(m("dir", &["pwsh", "npm"], ""), title("app", true));
        assert_eq!(m("dir", &[], "deploying"), title("app", true));
        assert_eq!(m("program", &["pwsh", "npm"], ""), title("npm", false));
        assert_eq!(m("program", &[], ""), title("PowerShell", false));
        assert_eq!(m("shelltitle", &[], "build"), title("build", false));
        assert_eq!(m("shelltitle", &[], ""), title("app", true));
    }

    #[test]
    fn custom_templates() {
        let c = |cwd: &str, running: &[&str], tpl: Option<&str>| t(cwd, running, "", "PowerShell", "custom", tpl);
        assert_eq!(c(APP, &["pwsh", "npm"], None), title("npm · app", false));
        assert_eq!(c(APP, &[], None), title("app", false), "an empty field drops its separator");
        assert_eq!(c("C:\\Users\\gus", &[], None), title("PowerShell", false));
        assert_eq!(c(APP, &[], Some("{parent}/{folder}")), title("repos/app", false));
        assert_eq!(c(APP, &[], Some("{path}")), title(APP, false));
        assert_eq!(c(APP, &[], Some("{nope}{folder}")), title("app", false));
        assert_eq!(c(APP, &[], Some("dev: {folder}")), title("dev: app", false));
        let long = format!("C:\\{}", "x".repeat(200));
        assert!(c(&long, &[], Some("{path}")).text.chars().count() <= 60, "a runaway template is truncated");
    }
}
