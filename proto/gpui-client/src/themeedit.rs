//! Settings → Custom themes, as the app's: each a built-in base with its
//! own name and background, text and accent colours; "Use" makes one the
//! theme, ✕ removes one (the active theme kept, its key shifted down past
//! it), and "+ New theme from current" copies the theme in use.

use crate::themes;
use serde_json::{json, Value};

fn list(config: &Value) -> Vec<Value> {
    config["custom_themes"].as_array().cloned().unwrap_or_default()
}

fn with_list(config: &Value, l: Vec<Value>) -> Value {
    let mut c = config.clone();
    if l.is_empty() {
        if let Some(o) = c.as_object_mut() {
            o.remove("custom_themes");
        }
    } else {
        c["custom_themes"] = Value::Array(l);
    }
    c
}

/// A colour as the app's colour input gives it: #rrggbb, lower case.
pub fn css(c: u32) -> String {
    format!("#{c:06x}")
}

/// The colours a custom theme shows: its own, or its base's.
pub fn colours(config: &Value, i: usize) -> (String, String, String) {
    let ct = &config["custom_themes"][i];
    let base = ct["base"].as_str().unwrap_or("one-dark");
    let all = themes::builtin();
    let b = all.iter().find(|d| d.key == base).or_else(|| all.iter().find(|d| d.key == "one-dark")).or(all.first());
    let own = |k: &str, from: fn(&themes::Def) -> u32| ct[k].as_str().and_then(themes::hex).map(css).or_else(|| b.map(|b| css(from(b)))).unwrap_or_default();
    (own("bg", |d| d.bg), own("fg", |d| d.fg), own("accent", |d| d.ansi[4]))
}

/// A field typed or picked: a blank name is "Custom n"; a colour that is
/// not one leaves it as it was.
pub fn set(config: &Value, i: usize, field: &str, value: &str) -> Value {
    let mut l = list(config);
    let Some(ct) = l.get_mut(i) else { return config.clone() };
    let v = value.trim();
    match field {
        "name" => ct["name"] = json!(if v.is_empty() { format!("Custom {}", i + 1) } else { v.to_string() }),
        "base" => ct["base"] = json!(v),
        "bg" | "fg" | "accent" => match themes::hex(v) {
            Some(c) => ct[field] = json!(css(c)),
            None => return config.clone(),
        },
        _ => return config.clone(),
    }
    with_list(config, l)
}

/// "Use": the theme becomes custom-i.
pub fn use_theme(config: &Value, i: usize) -> Value {
    let mut c = config.clone();
    c["theme"] = json!(format!("custom-{i}"));
    c
}

/// ✕: the theme goes. The one in use stays in use, its key one lower past
/// the removed one; removing the one in use goes back to One Dark.
pub fn remove(config: &Value, i: usize) -> Value {
    let mut l = list(config);
    if i >= l.len() {
        return config.clone();
    }
    l.remove(i);
    let mut c = with_list(config, l);
    if let Some(n) = config["theme"].as_str().and_then(|k| k.strip_prefix("custom-")).and_then(|n| n.parse::<usize>().ok()) {
        if n == i {
            c["theme"] = json!("one-dark");
        } else if n > i {
            c["theme"] = json!(format!("custom-{}", n - 1));
        }
    }
    c
}

/// "+ New theme from current": the theme in use, as a custom one, named
/// "My <its name>", on the same base (a custom theme's own base).
pub fn add_from_current(config: &Value) -> Value {
    let cur = themes::chosen(config);
    let base = match cur.key.strip_prefix("custom-").and_then(|n| n.parse::<usize>().ok()) {
        Some(n) => config["custom_themes"][n]["base"].as_str().unwrap_or("one-dark").to_string(),
        None => cur.key.clone(),
    };
    let mut l = list(config);
    l.push(json!({"name": format!("My {}", cur.label), "base": base, "bg": css(cur.bg), "fg": css(cur.fg), "accent": css(cur.ansi[4])}));
    with_list(config, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_from_current_copies_the_theme_in_use() {
        let c = add_from_current(&json!({"theme": "one-dark"}));
        let ct = &c["custom_themes"][0];
        let od = themes::builtin().iter().find(|d| d.key == "one-dark").unwrap();
        assert_eq!(ct["name"], format!("My {}", od.label));
        assert_eq!(ct["base"], "one-dark");
        assert_eq!(ct["bg"], css(od.bg));
        assert_eq!(ct["accent"], css(od.ansi[4]));
        // From a custom one: its base, not "custom-0".
        let c = add_from_current(&use_theme(&set(&c, 0, "name", "Mine"), 0));
        assert_eq!(c["custom_themes"][1]["base"], "one-dark");
        assert_eq!(c["custom_themes"][1]["name"], "My Mine");
    }

    #[test]
    fn fields_as_the_apps() {
        let c = json!({"custom_themes": [{"name": "A", "base": "one-dark"}]});
        assert_eq!(set(&c, 0, "name", " ")["custom_themes"][0]["name"], "Custom 1");
        assert_eq!(set(&c, 0, "bg", "#ABCDEF")["custom_themes"][0]["bg"], "#abcdef");
        assert_eq!(set(&c, 0, "bg", "nope"), c, "not a colour: unchanged");
        let (bg, _, _) = colours(&c, 0);
        assert_eq!(bg, css(themes::builtin().iter().find(|d| d.key == "one-dark").unwrap().bg), "unset: the base's");
    }

    #[test]
    fn removing_keeps_the_theme_in_use() {
        let c = json!({"theme": "custom-2", "custom_themes": [{"name": "A"}, {"name": "B"}, {"name": "C"}]});
        assert_eq!(remove(&c, 0)["theme"], "custom-1");
        assert_eq!(remove(&c, 2)["theme"], "one-dark");
        assert_eq!(remove(&c, 2)["custom_themes"].as_array().unwrap().len(), 2);
        let one = json!({"theme": "plain", "custom_themes": [{"name": "A"}]});
        let gone = remove(&one, 0);
        assert!(gone.get("custom_themes").is_none());
        assert_eq!(gone["theme"], "plain");
    }
}
