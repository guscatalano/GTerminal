//! `src/main.ts:4821` in the output, clickable: the app's filelinks.ts,
//! ported with its tests (tests/filelinks.mjs). A path is only offered
//! when the file is there, resolved against the shell's folder, and a
//! click opens it at the line in the editor (`editor_command`, VS Code by
//! default).

use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    /// Char range of the whole match in the line.
    pub start: usize,
    pub end: usize,
    pub path: String,
    pub line: u32,
    pub col: Option<u32>,
}

/// A path with an extension, then where in it: `path:line[:col]` (tsc,
/// eslint, rustc), or `path(line,col)` (MSBuild and .NET). The extension
/// is what keeps `warning: 42` and `11:04:31` from being files.
fn patterns() -> &'static [Regex; 2] {
    static P: OnceLock<[Regex; 2]> = OnceLock::new();
    P.get_or_init(|| {
        let path = r#"((?:[A-Za-z]:[\\/]|\.{1,2}[\\/]|~[\\/])?(?:[^\s:*?"<>|]+[\\/])*[^\s:*?"<>|/\\]+\.[A-Za-z][0-9A-Za-z_]{0,9})"#;
        [
            Regex::new(&format!(r"{path}:(\d+)(?::(\d+))?")).unwrap(),
            Regex::new(&format!(r"{path}\((\d+),(\d+)\)")).unwrap(),
        ]
    })
}

/// Everything in one line of output that names a file and a place in it.
/// Overlaps go to the earlier match, then the longer.
pub fn find_file_links(text: &str) -> Vec<FileLink> {
    let char_at = |byte: usize| text[..byte].chars().count();
    let mut found = Vec::new();
    for re in patterns() {
        for m in re.captures_iter(text) {
            let whole = m.get(0).unwrap();
            // A URL is not a path: judged on the whole run of non-space
            // text the match sits in, since the pattern happily starts
            // inside "https" at "s://example.com/x.js".
            let run_start = text[..whole.start()].rfind(' ').map_or(0, |i| i + 1);
            let run_end = text[whole.start()..].find(' ').map_or(text.len(), |i| whole.start() + i);
            if text[run_start..run_end].contains("://") {
                continue;
            }
            let Ok(line) = m[2].parse::<u32>() else { continue };
            // There is no line 0; `:0` is a duration or a ratio.
            if line < 1 {
                continue;
            }
            found.push(FileLink {
                start: char_at(whole.start()),
                end: char_at(whole.end()),
                path: m[1].to_string(),
                line,
                col: m.get(3).and_then(|c| c.as_str().parse().ok()),
            });
        }
    }
    found.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut out: Vec<FileLink> = Vec::new();
    for f in found {
        if out.last().is_some_and(|l| f.start < l.end) {
            continue;
        }
        out.push(f);
    }
    out
}

/// The path to open: relative ones against the shell's folder; absolute
/// ones, UNC included, as they are.
pub fn resolve_link(cwd: &str, path: &str) -> String {
    let p = path.replace('/', "\\");
    let b = p.as_bytes();
    let absolute = (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') || p.starts_with("\\\\");
    if absolute || p.starts_with("~\\") || cwd.is_empty() {
        return p;
    }
    format!("{}\\{}", cwd.trim_end_matches(['\\', '/']), p.strip_prefix(".\\").unwrap_or(&p))
}

pub const DEFAULT_EDITOR_COMMAND: &str = "code -g {file}:{line}:{col}";

/// The editor command as a program and its arguments: split first, then
/// filled in, so a path with a space stays one argument without anyone
/// quoting it. Never through a shell.
pub fn editor_argv(template: &str, file: &str, line: u32, col: Option<u32>) -> Option<(String, Vec<String>)> {
    let use_ = if template.trim().is_empty() { DEFAULT_EDITOR_COMMAND } else { template };
    static PARTS: OnceLock<Regex> = OnceLock::new();
    let parts: Vec<&str> = PARTS.get_or_init(|| Regex::new(r#""[^"]*"|\S+"#).unwrap()).find_iter(use_).map(|m| m.as_str()).collect();
    let unquote = |s: &str| if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') { s[1..s.len() - 1].to_string() } else { s.to_string() };
    let fill = |s: String| s.replace("{file}", file).replace("{line}", &line.to_string()).replace("{col}", &col.unwrap_or(1).to_string());
    let (first, rest) = parts.split_first()?;
    Some((fill(unquote(first)), rest.iter().map(|p| fill(unquote(p))).collect()))
}

/// The folder in the last OSC 9;9 in `text` - what the shell's prompt hook
/// sends - as the daemon reads it.
pub fn parse_cwd(text: &str) -> Option<String> {
    let start = text.rfind("\x1b]9;9;")? + 6;
    let rest = &text[start..];
    let end = rest.find(['\x07', '\x1b'])?;
    let path = rest[..end].trim_matches('"');
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(s: &str) -> Vec<(String, u32, Option<u32>)> {
        find_file_links(s).into_iter().map(|f| (f.path, f.line, f.col)).collect()
    }
    fn l(p: &str, line: u32, col: Option<u32>) -> (String, u32, Option<u32>) {
        (p.to_string(), line, col)
    }

    #[test]
    fn what_tools_print() {
        assert_eq!(one("src/main.ts(4821,13): error TS2554: wrong"), [l("src/main.ts", 4821, Some(13))], "tsc");
        assert_eq!(one("  --> src/mux.rs:1402:9"), [l("src/mux.rs", 1402, Some(9))], "eslint and rust");
        assert_eq!(one("at src/main.ts:120"), [l("src/main.ts", 120, None)]);
        let abs = r"C:\Users\crimson\source\repos\GTerminal\src\main.ts";
        assert_eq!(one(&format!("{abs}:4821")), [l(abs, 4821, None)], "a Windows absolute path");
        assert_eq!(one(r".\tests\visual.ps1:268"), [l(r".\tests\visual.ps1", 268, None)]);
        assert_eq!(one(r"    at Object.<anonymous> (C:\src\app\index.js:42:15)"), [l(r"C:\src\app\index.js", 42, Some(15))], "a stack trace");
        assert_eq!(one("src/a.ts:1 and src/b.ts:2"), [l("src/a.ts", 1, None), l("src/b.ts", 2, None)]);
    }

    #[test]
    fn what_is_not_a_file() {
        for s in [
            "11:04:31 PM  CPU 19%",
            "finished in 1:23",
            "warning: 42",
            "scale 16:9",
            "build.log:0",
            "see https://example.com/x.js:3 for more",
            "http://localhost:1420/src/main.ts:12",
            "node v24.14.1",
            "the file was updated at 4 pm",
        ] {
            assert_eq!(one(s), [], "{s}");
        }
    }

    #[test]
    fn one_link_spanning_line_and_column() {
        let f = find_file_links("src/main.ts:4821:13");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].end, "src/main.ts:4821:13".len());
        // Char positions, not bytes.
        assert_eq!(find_file_links("é src/a.ts:3")[0].start, 2);
    }

    #[test]
    fn resolving() {
        assert_eq!(resolve_link(r"C:\repo", r"src\main.ts"), r"C:\repo\src\main.ts");
        assert_eq!(resolve_link(r"C:\repo", "src/main.ts"), r"C:\repo\src\main.ts");
        assert_eq!(resolve_link(r"C:\repo", r".\src\a.ts"), r"C:\repo\src\a.ts");
        assert_eq!(resolve_link(r"C:\repo\", "a.ts"), r"C:\repo\a.ts");
        assert_eq!(resolve_link(r"C:\repo", r"D:\other\a.ts"), r"D:\other\a.ts");
        assert_eq!(resolve_link(r"C:\repo", r"\\server\share\a.ts"), r"\\server\share\a.ts");
        assert_eq!(resolve_link("", r"src\a.ts"), r"src\a.ts");
    }

    #[test]
    fn the_editor_command() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(editor_argv(DEFAULT_EDITOR_COMMAND, r"C:\repo\a.ts", 12, Some(3)), Some(("code".into(), s(&["-g", r"C:\repo\a.ts:12:3"]))));
        assert_eq!(editor_argv(DEFAULT_EDITOR_COMMAND, r"C:\repo\a.ts", 12, None), Some(("code".into(), s(&["-g", r"C:\repo\a.ts:12:1"]))));
        assert_eq!(
            editor_argv(r#""C:\Program Files\Editor\ed.exe" --line {line} {file}"#, r"C:\a b\x.ts", 7, None),
            Some((r"C:\Program Files\Editor\ed.exe".into(), s(&["--line", "7", r"C:\a b\x.ts"])))
        );
        assert_eq!(editor_argv("", "a.ts", 1, None).unwrap().0, "code");
        assert_eq!(editor_argv("   ", "a.ts", 1, None).unwrap().0, "code");
    }

    #[test]
    fn the_shells_folder() {
        assert_eq!(parse_cwd("x\x1b]9;9;C:\\Users\\me\x1b\\PS>"), Some(r"C:\Users\me".into()));
        assert_eq!(parse_cwd("\x1b]9;9;\"C:\\a\"\x07\x1b]9;9;C:\\b\x07"), Some(r"C:\b".into()), "the last one");
        assert_eq!(parse_cwd("\x1b]9;9;C:\\unfinished"), None);
    }
}
