//! The menu's shortcuts the person can change in the page's settings.

pub const NAMES: [&str; 10] = ["new", "switcher", "settings", "sidebar", "files", "git", "terminal", "tasks",
                               "health", "panel"];
// what the system or the editing keys already mean
const RESERVED: [&str; 10] = ["Mod+Q", "Mod+W", "Mod+R", "Mod+L", "Mod+T", "Mod+C", "Mod+V", "Mod+X", "Mod+Z",
                              "Mod+A"];

fn valid(value: &str) -> bool {
    let mut rest = value;
    for prefix in ["Mod+", "Alt+", "Shift+"] {
        rest = rest.strip_prefix(prefix).unwrap_or(rest);
    }
    let mut chars = rest.chars();
    let key = chars.next();
    chars.next().is_none() && value.contains('+') && !RESERVED.contains(&value)
        && key.is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || ",./;`=-".contains(c))
}

pub fn validate(keys: &serde_json::Value) -> Result<(), String> {
    let keys = keys.as_object().ok_or("Untrusted shortcut request")?;
    let mut seen = std::collections::HashSet::new();
    for (name, value) in keys {
        let value = value.as_str().unwrap_or("");
        if !NAMES.contains(&name.as_str()) || !valid(value) || !seen.insert(value) {
            return Err("Invalid or conflicting shortcut".into());
        }
    }
    Ok(())
}

/// The accelerator for menu item *name*: the person's choice, else *fallback*, in the menu's notation.
pub fn accelerator(shortcuts: Option<&serde_json::Value>, name: &str, fallback: &str) -> String {
    let chosen = shortcuts.and_then(|keys| keys.get(name)).and_then(|value| value.as_str());
    chosen.filter(|value| valid(value)).unwrap_or(fallback).replacen("Mod", "CmdOrCtrl", 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shortcuts_are_checked_before_they_reach_the_menu() {
        assert!(validate(&json!({"new": "Mod+N", "panel": "Mod+Alt+B"})).is_ok());
        assert!(validate(&json!({"panel": "Mod+Q"})).is_err(), "a reserved key");
        assert!(validate(&json!({"new": "Mod+N", "panel": "Mod+N"})).is_err(), "a conflict");
        assert!(validate(&json!({"evil": "Mod+N"})).is_err());
        assert!(validate(&json!({"new": "N"})).is_err(), "a key alone would eat typing");
        assert!(validate(&json!({"new": "Mod+NN"})).is_err());
        assert!(validate(&json!({"new": 4})).is_err());
        assert!(validate(&json!(["Mod+N"])).is_err());
        assert!(validate(&json!({"settings": "Mod+,"})).is_ok());
        let keys = json!({"new": "Mod+Shift+N"});
        assert_eq!(accelerator(Some(&keys), "new", "Mod+N"), "CmdOrCtrl+Shift+N");
        assert_eq!(accelerator(Some(&keys), "files", "Alt+1"), "Alt+1");
        assert_eq!(accelerator(None, "sidebar", "Mod+B"), "CmdOrCtrl+B");
    }
}
