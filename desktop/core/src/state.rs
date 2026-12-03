//! What the app keeps between starts (state.json in its data folder): the folder last worked in, the open session,
//! where the window was, a chosen CLI and the menu's shortcuts.
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

pub fn read(file: &Path) -> Map<String, Value> {
    match fs::read_to_string(file).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        Some(Value::Object(state)) => state,
        _ => Map::new(),                                // first start
    }
}

/// Merges *changes* into the saved state. A failure is not worth stopping for.
pub fn remember(file: &Path, changes: Map<String, Value>) {
    let mut state = read(file);
    state.extend(changes);
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(file, Value::Object(state).to_string() + "\n");
}

pub fn remember_one(file: &Path, key: &str, value: Value) {
    let mut changes = Map::new();
    changes.insert(key.to_string(), value);
    remember(file, changes);
}

pub fn is_folder(value: &Value) -> bool {
    value.as_str().map(|folder| Path::new(folder).is_dir()).unwrap_or(false)
}

/// The selected project, or None for **No project** and for a folder that has gone.
pub fn selected_folder(state: &Map<String, Value>) -> Option<String> {
    state.get("folder").filter(|folder| is_folder(folder)).and_then(|folder| folder.as_str().map(String::from))
}

/// Where the background server starts: the selected project, else the home folder (never "No project").
pub fn launch_folder(state: &Map<String, Value>, home: &Path) -> std::path::PathBuf {
    selected_folder(state).map(Into::into).unwrap_or_else(|| home.to_path_buf())
}

/// A folder the page asks to remember: null (No project) or a folder that exists, nothing else.
pub fn rememberable(folder: &Value) -> bool {
    folder.is_null() || is_folder(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_project_is_kept_as_null_and_a_gone_folder_is_not_selected() {
        let dir = std::env::temp_dir().join(format!("freehand-state-{}", std::process::id()));
        let project = dir.join("project");
        fs::create_dir_all(&project).unwrap();
        let file = dir.join("data").join("state.json");
        let home = Path::new("/home/someone");
        assert!(read(&file).is_empty());
        assert_eq!(launch_folder(&read(&file), home), home);
        remember_one(&file, "folder", json!(project.to_str().unwrap()));
        assert_eq!(selected_folder(&read(&file)).as_deref(), project.to_str());
        assert_eq!(launch_folder(&read(&file), home), project);
        remember_one(&file, "folder", Value::Null);
        assert_eq!(read(&file).get("folder"), Some(&Value::Null), "No project is null, not the string 'null'");
        assert_eq!(selected_folder(&read(&file)), None);
        assert_eq!(launch_folder(&read(&file), home), home, "the server still needs a real folder");
        remember_one(&file, "folder", json!(dir.join("gone").to_str().unwrap()));
        assert_eq!(selected_folder(&read(&file)), None);
        assert!(rememberable(&Value::Null) && rememberable(&json!(project.to_str().unwrap())));
        assert!(!rememberable(&json!("/gone/for/good")) && !rememberable(&json!(4)) && !rememberable(&json!("null")));
        remember_one(&file, "session", json!("#s1"));
        assert_eq!(read(&file).get("session"), Some(&json!("#s1")), "other keys are kept");
        fs::write(&file, "[1, 2]").unwrap();
        assert!(read(&file).is_empty(), "a state file that is not an object reads as empty");
        fs::remove_dir_all(&dir).unwrap();
    }
}
