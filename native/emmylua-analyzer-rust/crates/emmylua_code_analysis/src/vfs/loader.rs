use encoding_rs::{Encoding, UTF_8};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};
use wax::Pattern;

use log::{error, info};
use walkdir::WalkDir;

#[derive(Debug)]
pub struct LuaFileInfo {
    pub path: String,
    pub content: String,
}

impl LuaFileInfo {
    pub fn into_tuple(self) -> (PathBuf, Option<String>) {
        (PathBuf::from(self.path), Some(self.content))
    }
}

pub fn load_workspace_files(
    root: &Path,
    include_pattern: &[String],
    exclude_pattern: &[String],
    exclude_dir: &[PathBuf],
    encoding: Option<&str>,
) -> Result<Vec<LuaFileInfo>, Box<dyn Error>> {
    let encoding = encoding.unwrap_or("utf-8");
    let mut files = Vec::new();
    if root.is_file() {
        if let Some(content) = read_file_with_encoding(root, encoding) {
            files.push(LuaFileInfo {
                path: root.to_string_lossy().to_string(),
                content,
            });
        }

        return Ok(files);
    }

    let include_pattern = include_pattern
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<&str>>();

    let include_set = match wax::any(include_pattern) {
        Ok(glob) => glob,
        Err(e) => {
            error!("Invalid glob pattern: {:?}", e);
            return Ok(files);
        }
    };

    let exclude_pattern = exclude_pattern
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<&str>>();
    let exclude_set = match wax::any(exclude_pattern) {
        Ok(glob) => glob,
        Err(e) => {
            error!("Invalid ignore glob pattern: {:?}", e);
            return Ok(files);
        }
    };

    // IntelliJ-EmmyLua: walk first, then read on all cores. Opening tens of
    // thousands of small files one after another was most of the startup time
    // on Windows (30000 declaration files: 10.7 s out of an 18 s start).
    // Sorted by name so files get the same ids in the same order on every
    // machine: directory order differs between file systems, and where two
    // files assign the same global, which one wins follows that order.
    let mut paths = Vec::new();
    for entry in WalkDir::new(root)
        .follow_links(true)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| !exclude_dir.iter().any(|dir| e.path().starts_with(dir)))
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
    {
        let path = entry.path();
        let relative_path = path.strip_prefix(root)?;
        if exclude_set.is_match(relative_path) {
            continue;
        }

        if include_set.is_match(relative_path) {
            paths.push(entry.into_path());
        }
    }

    use rayon::prelude::*;
    files = paths
        .par_iter()
        .filter_map(|path| {
            read_file_with_encoding(path, encoding).map(|content| LuaFileInfo {
                path: path.to_string_lossy().to_string(),
                content,
            })
        })
        .collect();

    Ok(files)
}

pub fn read_file_with_encoding(path: &Path, encoding: &str) -> Option<String> {
    let origin_content = fs::read(path).ok()?;
    let encoding = Encoding::for_label(encoding.as_bytes()).unwrap_or(UTF_8);
    let (content, has_error) = encoding.decode_with_bom_removal(&origin_content);
    if has_error {
        error!("Error decoding file: {:?}", path);
        if encoding == UTF_8 {
            return None;
        }

        info!("Try utf-8 encoding");
        let (content, _, hash_error) = UTF_8.decode(&origin_content);
        if hash_error {
            error!("Try utf8 fail, error decoding file: {:?}", path);
            return None;
        }

        return Some(normalize_line_endings(&content));
    }

    Some(normalize_line_endings(&content))
}

/// IntelliJ-EmmyLua: files are kept with `\n` line ends, the text IntelliJ sends
/// for an open document, so opening a file that is unchanged on disk matches the
/// indexed text and needs no update (see `process_did_open_text_document`).
/// Positions are lines and columns, which `\r\n` → `\n` leaves as they are, and
/// Lua reads any line end in a long string as `\n`.
fn normalize_line_endings(content: &str) -> String {
    if content.contains("\r\n") {
        content.replace("\r\n", "\n")
    } else {
        content.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_is_read_as_lf() {
        let dir = std::env::temp_dir().join(format!("emmylua-crlf-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.lua");
        fs::write(&path, b"\xEF\xBB\xBFlocal a = [[x\r\ny]]\r\nreturn a\r\n").unwrap();
        assert_eq!(
            read_file_with_encoding(&path, "utf-8").as_deref(),
            Some("local a = [[x\ny]]\nreturn a\n")
        );
        fs::write(&path, b"local b = 1\nreturn b").unwrap();
        assert_eq!(
            read_file_with_encoding(&path, "utf-8").as_deref(),
            Some("local b = 1\nreturn b")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
