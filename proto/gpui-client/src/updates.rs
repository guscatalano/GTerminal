//! Whether a newer GTerminal is out: the app's own update.rs (copied by
//! build.rs), asked as the app's update_check asks it, for the dot on the
//! gear. The prototype only tells; installing stays the app's.

use serde_json::Value;

#[allow(dead_code)]
mod app {
    include!(concat!(env!("OUT_DIR"), "/update.rs"));
}

pub use app::Version;

/// The version this build is: the app's.
pub const CURRENT: &str = env!("GTERMINAL_VERSION");

/// The newer version to tell about, if any, by the app's rules: none when
/// update_auto is off or a version is pinned, pre-releases only when asked
/// for (or on the dev channel). A packaged (Store) install is told as the
/// app's update_check tells it: always, and stable only, since auto-update
/// and pinning are installer controls and the Store ships no pre-releases.
pub fn choose(config: &Value, list: &[Version], channel: &str, packaged: bool) -> Option<Version> {
    if packaged {
        return app::choose_update(CURRENT, list, Some(""), false).cloned();
    }
    if !config.get("update_auto").and_then(|v| v.as_bool()).unwrap_or(true) {
        return None;
    }
    let pin = config.get("update_pin").and_then(|v| v.as_str()).unwrap_or("");
    let pre = config.get("update_prerelease").and_then(|v| v.as_bool()).unwrap_or(channel == "dev");
    app::choose_update(CURRENT, list, Some(pin), pre).cloned()
}

/// The package family name when this runs from an MSIX (the Store's
/// install): the app's package_family_name. GTPROTO_PACKAGE pretends, for
/// the checks.
pub fn package_family() -> Option<String> {
    if let Some(p) = std::env::var_os("GTPROTO_PACKAGE") {
        return Some(p.to_string_lossy().into_owned());
    }
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    let mut len: u32 = 0;
    unsafe {
        GetCurrentPackageFamilyName(&mut len, std::ptr::null_mut());
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if GetCurrentPackageFamilyName(&mut len, buf.as_mut_ptr()) != 0 {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]);
        (!text.is_empty()).then_some(text)
    }
}

/// Where to go for a found version: the Store page of this package, where
/// the Update button is, or the release page for an installer build.
pub fn update_page(v: &Version, package: Option<&str>) -> String {
    match package {
        Some(pfn) => format!("ms-windows-store://pdp/?PFN={pfn}"),
        None => release_page(v),
    }
}

/// The releases: GitHub's list, or for the checks a file in its shape
/// (GTPROTO_RELEASES), so no check reaches the network. Blocking.
pub fn fetch() -> Result<Vec<Version>, String> {
    match std::env::var_os("GTPROTO_RELEASES") {
        Some(path) => std::fs::read_to_string(&path).map(|s| app::parse_releases(&s)).map_err(|e| e.to_string()),
        None => app::fetch_versions(),
    }
}

/// Whether the dot shows: a newer version, and not the one cleared. A
/// cleared dot stays cleared until something newer than it ships.
pub fn reminds(found: Option<&Version>, config: &Value) -> bool {
    found.is_some_and(|v| config.get("update_dismissed").and_then(|d| d.as_str()) != Some(v.version.as_str()))
}

/// Where a version's release is described.
pub fn release_page(v: &Version) -> String {
    format!("https://github.com/guscatalano/GTerminal/releases/tag/{}", v.tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn v(version: &str, pre: bool) -> Version {
        Version { tag: format!("v{version}"), version: version.into(), url: String::new(), file: String::new(), published_at: String::new(), prerelease: pre, relation: String::new() }
    }

    #[test]
    fn a_newer_stable_one_is_told_by_the_apps_rules() {
        let list = [v("999.0.0", true), v("998.0.0", false), v("0.0.1", false)];
        assert_eq!(choose(&json!({}), &list, "", false).map(|v| v.version), Some("998.0.0".into()), "the newest stable");
        assert_eq!(choose(&json!({}), &list, "dev", false).map(|v| v.version), Some("999.0.0".into()), "dev wants pre-releases");
        assert_eq!(choose(&json!({"update_prerelease": false}), &list, "dev", false).map(|v| v.version), Some("998.0.0".into()));
        assert!(choose(&json!({"update_auto": false}), &list, "", false).is_none(), "off is off");
        assert!(choose(&json!({"update_pin": "0.0.1"}), &list, "", false).is_none(), "pinned means pinned");
        assert!(choose(&json!({}), &[v("0.0.1", false)], "", false).is_none(), "nothing newer");
    }

    #[test]
    fn a_store_install_is_always_told_and_only_of_stable_ones() {
        let list = [v("999.0.0", true), v("998.0.0", false)];
        let off = json!({"update_auto": false, "update_pin": "0.0.1", "update_prerelease": true});
        assert_eq!(choose(&off, &list, "dev", true).map(|v| v.version), Some("998.0.0".into()));
        assert_eq!(update_page(&list[1], Some("GusCatalano.GTerminal_x")), "ms-windows-store://pdp/?PFN=GusCatalano.GTerminal_x");
        assert_eq!(update_page(&list[1], None), release_page(&list[1]));
    }

    #[test]
    fn a_cleared_dot_stays_cleared_for_that_version_only() {
        let found = v("998.0.0", false);
        assert!(reminds(Some(&found), &json!({})));
        assert!(!reminds(Some(&found), &json!({"update_dismissed": "998.0.0"})));
        assert!(reminds(Some(&found), &json!({"update_dismissed": "997.0.0"})), "something newer than the cleared one");
        assert!(!reminds(None, &json!({})));
    }

    #[test]
    fn the_checks_list_is_read_in_githubs_shape() {
        let dir = std::env::temp_dir().join(format!("gtproto-releases-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("r.json");
        std::fs::write(&file, r#"[{"tag_name":"v998.0.0","prerelease":false,"assets":[{"name":"g.msi","browser_download_url":"https://github.com/guscatalano/GTerminal/releases/download/v998.0.0/g.msi"}]}]"#).unwrap();
        let list = app::parse_releases(&std::fs::read_to_string(&file).unwrap());
        assert_eq!(list.len(), 1);
        assert_eq!(release_page(&list[0]), "https://github.com/guscatalano/GTerminal/releases/tag/v998.0.0");
        let _ = std::fs::remove_dir_all(dir);
    }
}
