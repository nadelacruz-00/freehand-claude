//! A last-mile write-ahead copy of the page's UI changes, kept while the local service cannot take them.
use serde_json::{Map, Value};
use std::fs;
use std::io::Write;
use std::path::Path;

const LIMIT: usize = 96_000_000;

fn allowed(key: &str) -> bool {
    key.starts_with("freehand.") || ["folded", "next", "noside"].contains(&key)
}

pub fn read(file: &Path) -> Map<String, Value> {
    match fs::read_to_string(file).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        Some(Value::Object(data)) => data,
        _ => Map::new(),
    }
}

fn write(file: &Path, data: Map<String, Value>) -> Result<(), String> {
    let encoded = Value::Object(data).to_string();
    if encoded.len() > LIMIT {
        return Err("Draft recovery storage exceeds 96 MB".into());
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temporary = file.with_extension("json.tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);                            // drafts are the person's text: readable by them only
    }
    let mut out = options.open(&temporary).map_err(|e| e.to_string())?;
    out.write_all(encoded.as_bytes()).map_err(|e| e.to_string())?;
    drop(out);
    fs::rename(&temporary, file).map_err(|e| e.to_string())
}

pub fn save(file: &Path, changes: &Map<String, Value>) -> Result<(), String> {
    let mut data = read(file);
    for (key, value) in changes {
        if !allowed(key) || key.len() > 200 {
            return Err("Invalid UI preference key".into());
        }
        let merged = match (value, data.get(key)) {
            (Value::Object(new), Some(Value::Object(old))) => {
                let mut both = old.clone();
                both.extend(new.clone());
                Value::Object(both)
            }
            _ => value.clone(),
        };
        data.insert(key.clone(), merged);
    }
    write(file, data)
}

/// Forgets what the service has confirmed, unless it changed again since.
pub fn ack(file: &Path, changes: &Map<String, Value>) -> Result<(), String> {
    let mut data = read(file);
    for (key, value) in changes {
        match (value, data.get_mut(key)) {
            (Value::Object(parts), Some(Value::Object(kept))) => {
                for (part, entry) in parts {
                    if kept.get(part) == Some(entry) {
                        kept.remove(part);
                    }
                }
                if kept.is_empty() {
                    data.remove(key);
                }
            }
            (value, Some(kept)) if kept == value => {
                data.remove(key);
            }
            _ => {}
        }
    }
    write(file, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn keeps_only_what_the_service_has_not_confirmed() {
        let dir = std::env::temp_dir().join(format!("freehand-recovery-{}", std::process::id()));
        let file = dir.join("recovery.json");
        save(&file, &map(json!({"freehand.drafts": {"a": "first", "b": "other"}, "freehand.sideWidth": "300"})))
            .unwrap();
        save(&file, &map(json!({"freehand.drafts": {"a": "latest"}}))).unwrap();
        ack(&file, &map(json!({"freehand.drafts": {"a": "first", "b": "other"}, "freehand.sideWidth": "300"})))
            .unwrap();
        assert_eq!(read(&file), map(json!({"freehand.drafts": {"a": "latest"}})));
        ack(&file, &map(json!({"freehand.drafts": {"a": "latest"}}))).unwrap();
        assert!(read(&file).is_empty());
        assert!(save(&file, &map(json!({"credentials": "forbidden"}))).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
