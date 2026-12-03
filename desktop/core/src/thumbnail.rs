//! Which files may get a system thumbnail: documents on this disk, never anything that could run or reach the network.
use std::path::Path;

const DOCUMENTS: [&str; 13] = ["pdf", "xls", "xlsx", "ods", "doc", "docx", "odt", "ppt", "pptx", "odp", "pages",
                                "numbers", "key"];
pub const MAX_SIZE: u64 = 64_000_000;

pub fn eligible(file: &str) -> bool {
    if file.contains('\0') || file.starts_with("//") || file.starts_with("\\\\") || !Path::new(file).is_absolute() {
        return false;
    }
    let extension = Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    DOCUMENTS.contains(&extension.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_documents() {
        assert!(eligible("/data/考勤统计-1.xls") && eligible("/data/Report.PDF"));
        for bad in ["relative.xls", "/data/nul\0.xls", "https://example.com/a.xls", "//remote/share/a.xls",
                    "\\\\remote\\share\\a.xls", "/data/run.exe", "/data/macro.xlsm", "/data/notes.txt", ""] {
            assert!(!eligible(bad), "{bad:?}");
        }
    }
}
