use encoding_rs::{Encoding, UTF_8};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};
use wax::Pattern;

use log::{error, info};
use rayon::prelude::*;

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

    let walk = Walk {
        root,
        encoding,
        is_wanted: &|relative_path| {
            !exclude_set.is_match(relative_path) && include_set.is_match(relative_path)
        },
        exclude_dir,
    };
    if walk.is_excluded(root) {
        return Ok(files);
    }
    Ok(walk.files_in(root, &[]))
}

/// IntelliJ-EmmyLua: lists the directories and reads the files on all cores. Going through
/// tens of thousands of small files one after another was most of the startup time on Windows
/// (30000 declaration files: 10.7 s out of an 18 s start).
///
/// The files come sorted by name, directory by directory, so they get the same ids in the same
/// order on every machine: directory order differs between file systems, and where two files
/// assign the same global, which one wins follows that order.
struct Walk<'a> {
    root: &'a Path,
    encoding: &'a str,
    /// Takes the path relative to `root`.
    is_wanted: &'a (dyn Fn(&Path) -> bool + Sync),
    exclude_dir: &'a [PathBuf],
}

impl Walk<'_> {
    fn is_excluded(&self, path: &Path) -> bool {
        self.exclude_dir.iter().any(|dir| path.starts_with(dir))
    }

    /// `linked_from`: the real directories that the links followed to get here are in.
    fn files_in(&self, dir: &Path, linked_from: &[PathBuf]) -> Vec<LuaFileInfo> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut entries: Vec<fs::DirEntry> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        entries
            .par_iter()
            .flat_map_iter(|entry| self.files_at(entry, dir, linked_from))
            .collect()
    }

    fn files_at(&self, entry: &fs::DirEntry, dir: &Path, linked: &[PathBuf]) -> Vec<LuaFileInfo> {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            return Vec::new();
        };
        if self.is_excluded(&path) {
            return Vec::new();
        }
        if kind.is_dir() {
            return self.files_in(&path, linked);
        }
        if kind.is_symlink() && path.is_dir() {
            return match follow_link(&path, dir, linked) {
                Some(linked) => self.files_in(&path, &linked),
                None => Vec::new(),
            };
        }
        let is_file = kind.is_file() || (kind.is_symlink() && path.is_file());
        if !is_file || !path.strip_prefix(self.root).is_ok_and(self.is_wanted) {
            return Vec::new();
        }
        let content = read_file_with_encoding(&path, self.encoding);
        content
            .map(|content| LuaFileInfo {
                path: path.to_string_lossy().to_string(),
                content,
            })
            .into_iter()
            .collect()
    }
}

/// `linked_from` for the directory that the link at `path`, in `dir`, leads to. `None` when that
/// is a directory the walk is already in: following it would never end.
fn follow_link(path: &Path, dir: &Path, linked_from: &[PathBuf]) -> Option<Vec<PathBuf>> {
    // Some virtual drives on Windows cannot tell; the number of links ends a loop there.
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let target = real(path);
    let mut linked_from = linked_from.to_vec();
    linked_from.push(real(dir));
    let is_loop = linked_from.iter().any(|from| from.starts_with(&target));
    (!is_loop && linked_from.len() <= MAX_NESTED_LINKS).then_some(linked_from)
}

/// Links to directories followed on the way to a file.
const MAX_NESTED_LINKS: usize = 16;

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

    #[test]
    fn files_come_sorted_directory_by_directory() {
        let dir = std::env::temp_dir().join(format!("emmylua-walk-{}", std::process::id()));
        for (path, text) in [
            ("b.lua", "b"),
            ("a/z.lua", "az"),
            ("a/inner/x.lua", "ax"),
            ("a.lua", "a"),
            ("skipped/s.lua", "s"),
            ("c/ignored.lua", "i"),
            ("c/notes.txt", "n"),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        // A link back up, and one to a directory outside the workspace that links back in.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = dir.with_extension("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("o.lua"), "o").unwrap();
            let _ = fs::remove_file(outside.join("back"));
            symlink(&dir, outside.join("back")).unwrap();
            for (target, link) in [(&dir, "a/up"), (&outside, "d")] {
                let _ = fs::remove_file(dir.join(link));
                symlink(target, dir.join(link)).unwrap();
            }
        }
        let files = load_workspace_files(
            &dir,
            &["**/*.lua".to_string()],
            &["**/ignored.lua".to_string()],
            &[dir.join("skipped")],
            None,
        )
        .unwrap();
        let texts: Vec<_> = files.iter().map(|file| file.content.as_str()).collect();
        let linked: &[&str] = if cfg!(unix) { &["o"] } else { &[] };
        assert_eq!(texts, [&["ax", "az", "a", "b"], linked].concat());
        let _ = fs::remove_dir_all(dir.with_extension("outside"));
        let _ = fs::remove_dir_all(&dir);
    }
}
