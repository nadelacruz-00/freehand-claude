//! On Windows the CLI runs in WSL2 (it needs POSIX bash), and the window talks to it at 127.0.0.1, which WSL2
//! shares with Windows. Paths the page hands to the service are Linux paths there.

/// The program the service starts with: inside WSL2, the user's `freehand`, found as a login shell finds it.
pub const PROGRAM: &str = "wsl.exe";
/// Ends when its input closes: while the app runs it keeps WSL2 from stopping the distribution and the service in it.
pub const KEEPER: [&str; 4] = ["--exec", "sh", "-c", "cat > /dev/null"];
const MISSING: &str = "freehand-is-not-installed-in-wsl";
const SCRIPT: &str = "PATH=\"$HOME/.local/bin:$PATH\"; command -v freehand > /dev/null 2>&1 || \
                      { echo freehand-is-not-installed-in-wsl >&2; exit 127; }; exec freehand web --background";

/// Arguments to `wsl.exe` that start the background service in `folder` (a Linux path), or in the WSL2 home.
pub fn service_args(folder: Option<&str>) -> Vec<String> {
    let folder = folder.filter(|f| f.starts_with('/')).unwrap_or("~");
    ["--cd", folder, "--exec", "sh", "-lc", SCRIPT].iter().map(|s| s.to_string()).collect()
}

/// A Windows path as WSL2 sees it: a drive under /mnt, a path in a distribution (\\wsl$ or \\wsl.localhost) as
/// itself. None for a path WSL2 cannot reach, such as a network share.
pub fn linux_path(windows: &str) -> Option<String> {
    let path = windows.strip_prefix(r"\\?\").unwrap_or(windows).replace('\\', "/");
    if path.starts_with('/') && !path.starts_with("//") {
        return Some(path);                              // already a Linux path
    }
    for share in ["//wsl.localhost/", "//wsl$/"] {
        if path.len() >= share.len() && path[..share.len()].eq_ignore_ascii_case(share) {
            let rest = &path[share.len()..];
            return Some(rest.find('/').map(|i| rest[i..].to_string()).unwrap_or_else(|| "/".into()));
        }
    }
    let mut chars = path.chars();
    match (chars.next(), chars.next(), chars.as_str()) {
        (Some(drive), Some(':'), rest) if drive.is_ascii_alphabetic() && (rest.is_empty() || rest.starts_with('/')) => {
            Some(format!("/mnt/{}{}", drive.to_ascii_lowercase(), rest.trim_end_matches('/')))
        }
        _ => None,
    }
}

/// `wsl.exe` writes its own messages in UTF-16; what runs inside it writes UTF-8.
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = bytes.len() >= 2 && bytes.len().is_multiple_of(2) && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count()
        * 2 > bytes.len() / 2;
    if utf16 {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units).trim_start_matches('\u{feff}').to_string();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// What to tell the user when the service did not start, if WSL2 or Freehand in it is missing.
pub fn explain(output: &str, code: Option<i32>, install: &str) -> Option<String> {
    let lower = output.to_lowercase();
    if output.contains(MISSING) || code == Some(127) && !lower.contains("wsl") {
        return Some(format!("Freehand is not installed in WSL2. Open WSL2 (the Ubuntu app, or `wsl` in PowerShell) \
                             and run:\n{install}\nThen choose Retry."));
    }
    let no_wsl = ["no installed distributions", "wsl_e_default_distro_not_found", "is not installed",
                  "wsl --install", "virtual machine platform", "program not found", "enable the virtual machine"];
    if no_wsl.iter().any(|text| lower.contains(text)) {
        return Some(format!("Freehand on Windows runs in WSL2, which is not set up. In PowerShell run \
                             `wsl --install`, restart Windows, then in WSL2 run:\n{install}\nThen choose Retry.\n\n\
                             {}", output.trim()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_become_the_paths_wsl_sees() {
        assert_eq!(linux_path(r"C:\Users\me\project").as_deref(), Some("/mnt/c/Users/me/project"));
        assert_eq!(linux_path(r"d:\").as_deref(), Some("/mnt/d"));
        assert_eq!(linux_path(r"\\?\C:\a b\c.txt").as_deref(), Some("/mnt/c/a b/c.txt"));
        assert_eq!(linux_path(r"\\wsl.localhost\Ubuntu\home\me\x").as_deref(), Some("/home/me/x"));
        assert_eq!(linux_path(r"\\WSL$\Ubuntu-24.04\home").as_deref(), Some("/home"));
        assert_eq!(linux_path(r"\\wsl$\Ubuntu").as_deref(), Some("/"));
        assert_eq!(linux_path("/home/me").as_deref(), Some("/home/me"));
        assert_eq!(linux_path(r"\\server\share\x"), None);
        assert_eq!(linux_path("relative"), None);
    }

    #[test]
    fn the_service_starts_in_a_linux_folder_or_the_wsl_home() {
        let args = service_args(Some("/home/me/p"));
        assert_eq!(&args[..5], ["--cd", "/home/me/p", "--exec", "sh", "-lc"]);
        assert!(args[5].ends_with("exec freehand web --background"));
        assert_eq!(service_args(Some(r"C:\Users\me"))[1], "~");
        assert_eq!(service_args(None)[1], "~");
    }

    #[test]
    fn missing_wsl_or_cli_is_explained_and_other_errors_are_not() {
        let utf16: Vec<u8> = "\u{feff}Windows Subsystem for Linux has no installed distributions."
            .encode_utf16().flat_map(u16::to_le_bytes).collect();
        let text = decode(&utf16);
        assert_eq!(text, "Windows Subsystem for Linux has no installed distributions.");
        assert_eq!(decode(b"plain"), "plain");
        assert!(explain(&text, Some(1), "INSTALL").unwrap().contains("wsl --install"));
        assert!(explain(MISSING, Some(127), "INSTALL").unwrap().contains("not installed in WSL2"));
        assert!(explain("wsl.exe: program not found", None, "INSTALL").is_some(), "no WSL at all");
        assert!(explain("Traceback: boom", Some(1), "INSTALL").is_none());
    }
}
