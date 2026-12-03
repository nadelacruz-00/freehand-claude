//! Which `freehand` the app runs. An app started from the Finder or a launcher does not get the shell's PATH, so the
//! usual install locations are looked at too.
use std::path::{Path, PathBuf};

pub struct Lookup {
    pub explicit: Option<String>,                       // FREEHAND_BIN names the command outright
    pub source_checkout: Option<PathBuf>,               // run from source: the repository root
    pub resources: Option<PathBuf>,                     // the bundle's resource folder
    pub chosen: Option<String>,                         // picked in the recovery window
    pub path: String,
    pub home: PathBuf,
}

pub fn find(lookup: &Lookup, executable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if let Some(explicit) = lookup.explicit.as_ref().filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    let exe = if cfg!(windows) { "freehand.exe" } else { "freehand" };
    let mut candidates = Vec::new();
    if let Some(root) = &lookup.source_checkout {
        candidates.push(root.join(".venv").join(if cfg!(windows) { "Scripts" } else { "bin" }).join(exe));
    }
    if let Some(resources) = &lookup.resources {
        candidates.push(resources.join("freehand").join(exe));
    }
    if let Some(chosen) = &lookup.chosen {
        candidates.push(PathBuf::from(chosen));
    }
    let dirs = std::env::split_paths(&lookup.path).chain([lookup.home.join(".local").join("bin"),
                                                          "/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    candidates.extend(dirs.filter(|dir| !dir.as_os_str().is_empty()).map(|dir| dir.join(exe)));
    candidates.into_iter().find(|candidate| executable(candidate))
}

pub fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn a_source_run_prefers_its_checkout_then_the_bundle_then_an_installed_cli() {
        let accessible = RefCell::new(vec!["/repo/.venv/bin/freehand", "/resources/freehand/freehand",
                                           "/installed/freehand", "/home/me/.local/bin/freehand"]);
        let check = |path: &Path| accessible.borrow().iter().any(|file| Path::new(file) == path);
        let mut lookup = Lookup { explicit: None, source_checkout: Some("/repo".into()),
                                  resources: Some("/resources".into()), chosen: None, path: "/installed".into(),
                                  home: "/home/me".into() };
        assert_eq!(find(&lookup, check), Some("/repo/.venv/bin/freehand".into()));
        lookup.explicit = Some("/explicit/freehand".into());
        assert_eq!(find(&lookup, check), Some("/explicit/freehand".into()));
        lookup.explicit = None;
        lookup.source_checkout = None;
        assert_eq!(find(&lookup, check), Some("/resources/freehand/freehand".into()), "a release runs its own");
        accessible.borrow_mut().retain(|file| !file.starts_with("/resources"));
        lookup.chosen = Some("/chosen/freehand".into());
        accessible.borrow_mut().push("/chosen/freehand");
        assert_eq!(find(&lookup, check), Some("/chosen/freehand".into()));
        lookup.chosen = None;
        assert_eq!(find(&lookup, check), Some("/installed/freehand".into()));
        lookup.path = String::new();
        assert_eq!(find(&lookup, check), Some("/home/me/.local/bin/freehand".into()), "PATH of a launcher");
        accessible.borrow_mut().clear();
        assert_eq!(find(&lookup, check), None);
    }
}
