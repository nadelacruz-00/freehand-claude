//! Which release an installed app may update to, and which official installer suits it. Release discovery is
//! separate from installation: preview releases need not have a prerelease SemVer suffix.
use semver::Version;
use serde_json::Value;

/// The repository whose releases the app updates to: a fork's builds name the fork (`owner/name`).
pub const REPOSITORY: &str = match option_env!("FREEHAND_RELEASE_REPOSITORY") {
    Some(repository) => repository,
    None => "microsoft/FreeHand",
};

pub fn releases() -> String {
    format!("https://github.com/{REPOSITORY}/releases")
}

pub fn api() -> String {
    format!("https://api.github.com/repos/{REPOSITORY}/releases")
}

/// The API address that lists a channel's candidates: the latest stable release, or the latest 100 of any kind.
pub fn discovery_url(channel: &str) -> Option<String> {
    match channel {
        "stable" => Some(format!("{}/latest", api())),
        "preview" => Some(format!("{}?per_page=100", api())),
        _ => None,
    }
}

/// The newest published release above *current* on *channel*. Never an older or equal version, never a draft, and
/// on stable never a GitHub prerelease or a prerelease version string.
pub fn latest_release(releases: &[Value], current: &str, channel: &str) -> Result<Option<Value>, String> {
    let current = Version::parse(current).map_err(|_| "Invalid update settings")?;
    if !["preview", "stable"].contains(&channel) {
        return Err("Invalid update settings".into());
    }
    let mut best: Option<(Version, &Value)> = None;
    for release in releases {
        let tag = release.get("tag_name").and_then(Value::as_str).unwrap_or("");
        let Some(text) = tag.strip_prefix('v') else { continue };
        let Ok(version) = Version::parse(text) else { continue };
        let draft = release.get("draft").and_then(Value::as_bool).unwrap_or(true);
        let prerelease = release.get("prerelease").and_then(Value::as_bool).unwrap_or(true);
        let allowed = channel == "preview" || (!prerelease && version.pre.is_empty());
        if version.to_string() != text || draft || !allowed || version <= current {
            continue;
        }
        if best.as_ref().is_none_or(|(seen, _)| version > *seen) {
            best = Some((version, release));
        }
    }
    Ok(best.map(|(_, release)| release.clone()))
}

/// The official installer names for this computer, as the release workflow's bundles name them.
pub fn installer_names(version: &str, os: &str, arch: &str, package: &str) -> Vec<String> {
    match (os, arch, package) {
        ("macos", "aarch64", _) => vec![format!("Freehand_{version}_aarch64.dmg")],
        ("macos", "x86_64", _) => vec![format!("Freehand_{version}_x64.dmg")],
        ("linux", "x86_64", "deb") => vec![format!("Freehand_{version}_amd64.deb")],
        ("linux", "x86_64", "rpm") => vec![format!("Freehand-{version}-1.x86_64.rpm")],
        ("linux", "x86_64", _) => vec![format!("Freehand_{version}_amd64.AppImage")],
        ("linux", "aarch64", "deb") => vec![format!("Freehand_{version}_arm64.deb")],
        ("windows", "x86_64", "msi") => vec![format!("Freehand_{version}_x64_en-US.msi")],
        ("windows", "x86_64", _) => vec![format!("Freehand_{version}_x64-setup.exe")],
        _ => vec![],
    }
}

/// The download address of this computer's installer in *release*, only when the release really has it; else the
/// release page. Never a package for another architecture.
pub fn download_url(release: &Value, os: &str, arch: &str, package: &str) -> (String, bool) {
    let tag = release.get("tag_name").and_then(Value::as_str).unwrap_or("");
    let assets = release.get("assets").and_then(Value::as_array).cloned().unwrap_or_default();
    for name in installer_names(tag.trim_start_matches('v'), os, arch, package) {
        let url = format!("{}/download/{tag}/{}", releases(), url::form_urlencoded::byte_serialize(name.as_bytes())
            .collect::<String>());
        let listed = assets.iter().any(|asset| asset.get("name").and_then(Value::as_str) == Some(&name)
            && asset.get("browser_download_url").and_then(Value::as_str) == Some(&url));
        if listed {
            return (url, true);
        }
    }
    (format!("{}/tag/{tag}", releases()), false)
}

/// Whether this installation can replace itself: a signed Mac app, a Windows installer, or a Linux AppImage or deb.
/// Others (an unsigned Mac preview, an RPM, which dnf manages) get the official download instead.
pub fn installs_in_place(os: &str, package: &str, mac_signed: bool) -> bool {
    match os {
        "macos" => mac_signed,
        "windows" => true,
        "linux" => ["appimage", "deb"].contains(&package),
        _ => false,
    }
}

/// The feed of one release, pinned so a preview channel does not follow GitHub's stable-only /latest address.
pub fn feed_url(tag: &str) -> String {
    format!("{}/download/{tag}/latest.json", releases())
}

/// The service heartbeat once a minute: after two missed pings the service is started again, and a busy older build
/// (`stale`) is replaced as soon as it answers that it is idle. Returns (misses, replace).
pub fn heartbeat(misses: u32, ping: Option<&Value>, stale: bool) -> (u32, bool) {
    match ping {
        Some(reply) => (0, stale && reply.get("busy").and_then(Value::as_bool) == Some(false)),
        None if misses + 1 >= 2 => (0, true),
        None => (misses + 1, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, prerelease: bool, draft: bool) -> Value {
        json!({ "tag_name": tag, "prerelease": prerelease, "draft": draft, "assets": [] })
    }

    #[test]
    fn channels_choose_newer_published_releases_only() {
        let releases = [release("v0.1.0", false, false), release("v0.2.0", true, false),
                        release("v0.3.0", false, true), release("v0.2.1-beta.1", false, false),
                        release("v0.1.2", false, false), release("v00.9.0", false, false),
                        release("0.9.0", false, false)];
        let tag = |found: Option<Value>| found.map(|r| r["tag_name"].as_str().unwrap().to_string());
        assert_eq!(tag(latest_release(&releases, "0.1.1", "preview").unwrap()).as_deref(), Some("v0.2.1-beta.1"),
                   "preview includes prereleases, whatever their version looks like, but never drafts");
        assert_eq!(tag(latest_release(&releases, "0.1.1", "stable").unwrap()).as_deref(), Some("v0.1.2"));
        assert_eq!(tag(latest_release(&releases, "0.2.1-beta.1", "preview").unwrap()), None, "never equal or older");
        assert!(latest_release(&releases, "not-a-version", "preview").is_err());
        assert!(latest_release(&releases, "0.1.1", "nightly").is_err());
        assert_eq!(discovery_url("stable").unwrap(), format!("{}/latest", api()));
        assert!(discovery_url("nightly").is_none());
    }

    #[test]
    fn the_download_matches_this_computer_or_falls_back_to_the_release_page() {
        let base = format!("{}/download/v0.2.0/", releases());
        let release = json!({ "tag_name": "v0.2.0", "assets": [
            { "name": "Freehand_0.2.0_aarch64.dmg",
              "browser_download_url": base.clone() + "Freehand_0.2.0_aarch64.dmg" },
            { "name": "Freehand-0.2.0-1.x86_64.rpm",
              "browser_download_url": base.clone() + "Freehand-0.2.0-1.x86_64.rpm" },
            { "name": "Freehand_0.2.0_x64-setup.exe", "browser_download_url": "https://elsewhere.example/a.exe" },
        ] });
        assert_eq!(download_url(&release, "macos", "aarch64", ""), (base.clone() + "Freehand_0.2.0_aarch64.dmg", true));
        assert_eq!(download_url(&release, "linux", "x86_64", "rpm"), (base + "Freehand-0.2.0-1.x86_64.rpm", true));
        let page = (format!("{}/tag/v0.2.0", releases()), false);
        assert_eq!(download_url(&release, "macos", "x86_64", ""), page, "never the other architecture's DMG");
        assert_eq!(download_url(&release, "windows", "x86_64", "nsis"), page, "only the official address");
        assert_eq!(installer_names("0.2.0", "linux", "aarch64", "deb"), ["Freehand_0.2.0_arm64.deb"]);
        assert!(installer_names("0.2.0", "linux", "aarch64", "appimage").is_empty());
        assert!(!installs_in_place("macos", "", false) && installs_in_place("macos", "", true));
        assert!(installs_in_place("linux", "deb", false) && !installs_in_place("linux", "rpm", false));
        assert!(!installs_in_place("linux", "", false), "an unpacked build downloads by hand");
        assert_eq!(feed_url("v0.2.0"), format!("{}/download/v0.2.0/latest.json", releases()));
    }

    #[test]
    fn a_stale_service_is_replaced_once_idle_and_a_gone_one_after_two_misses() {
        assert_eq!(heartbeat(0, Some(&json!({ "busy": true })), true), (0, false), "never interrupts work");
        assert_eq!(heartbeat(0, Some(&json!({ "busy": false })), true), (0, true));
        assert_eq!(heartbeat(0, Some(&json!({})), true), (0, false), "an unknown state is not idle");
        assert_eq!(heartbeat(0, Some(&json!({ "busy": false })), false), (0, false), "a current service stays");
        assert_eq!(heartbeat(0, None, false), (1, false));
        assert_eq!(heartbeat(1, None, false), (0, true));
    }
}
