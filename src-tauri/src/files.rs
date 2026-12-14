//! Container file browser: list a directory inside a container, and copy
//! files out of it or into it with `docker cp`.
//!
//! Listing runs `ls -lAn` in the container (with `LC_ALL=C` for a fixed date
//! format), so it needs a running container with `ls`: coreutils and busybox
//! both work, distroless images don't. Copying uses the engine's archive API
//! through `docker cp`, which works on stopped containers and needs nothing
//! in the image.

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::error::{AppError, Result};
use crate::process;
use crate::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    /// `dir`, `file`, `link` or `other` (devices, sockets, pipes).
    pub kind: &'static str,
    /// Bytes, for regular files and links.
    pub size: Option<u64>,
    /// e.g. `-rw-r--r--`.
    pub mode: String,
    pub uid: String,
    pub gid: String,
    /// As `ls` prints it: `May  4 10:00` or `May  4  2024`.
    pub modified: String,
    /// Where a symlink points.
    pub target: Option<String>,
}

/// Split off the next whitespace-separated field, returning it and the rest
/// with leading whitespace removed.
fn next_field(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    Some((&s[..end], s[end..].trim_start()))
}

/// One line of `LC_ALL=C ls -lAn`:
/// `mode links uid gid size month day time-or-year name[ -> target]`.
/// Device files have `major, minor` in place of the size.
fn parse_line(line: &str) -> Option<FileEntry> {
    let (mode, rest) = next_field(line)?;
    if mode.len() < 10 {
        return None; // "total 1016" and the like
    }
    let (_links, rest) = next_field(rest)?;
    let (uid, rest) = next_field(rest)?;
    let (gid, rest) = next_field(rest)?;
    let (size, mut rest) = next_field(rest)?;
    let device = matches!(mode.as_bytes()[0], b'c' | b'b');
    if device {
        rest = next_field(rest)?.1; // the minor number
    }
    let (month, rest) = next_field(rest)?;
    let (day, rest) = next_field(rest)?;
    let (time, name) = next_field(rest)?;
    if name.is_empty() {
        return None;
    }
    let kind = match mode.as_bytes()[0] {
        b'd' => "dir",
        b'-' => "file",
        b'l' => "link",
        _ => "other",
    };
    let (name, target) = match (kind, name.split_once(" -> ")) {
        ("link", Some((n, t))) => (n.to_string(), Some(t.to_string())),
        _ => (name.to_string(), None),
    };
    Some(FileEntry {
        name,
        kind,
        size: if device { None } else { size.parse().ok() },
        mode: mode.to_string(),
        uid: uid.into(),
        gid: gid.into(),
        modified: format!("{month} {day:>2} {time:>5}"),
        target,
    })
}

fn parse_listing(out: &str) -> Vec<FileEntry> {
    let mut entries: Vec<FileEntry> = out.lines().filter_map(parse_line).collect();
    // Folders first, then by name.
    entries.sort_by(|a, b| (a.kind != "dir", &a.name).cmp(&(b.kind != "dir", &b.name)));
    entries
}

/// A container path must be absolute; `docker cp` resolves it in the
/// container's filesystem.
fn absolute(path: &str) -> Result<&str> {
    let path = path.trim();
    if path.starts_with('/') {
        Ok(path)
    } else {
        Err(AppError::msg(format!("not an absolute path: {path}")))
    }
}

#[tauri::command]
pub async fn container_files(app: AppHandle, id: String, path: String) -> Result<Vec<FileEntry>> {
    let path = absolute(&path)?;
    let docker = app.state::<AppState>().docker().await?;
    // A trailing slash makes ls list a symlinked directory's contents.
    let dir = if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    };
    let cmd = docker.cli(&[
        "container",
        "exec",
        "-e",
        "LC_ALL=C",
        &id,
        "ls",
        "-lAn",
        "--",
        &dir,
    ])?;
    match process::output(cmd, Duration::from_secs(20)).await {
        Ok(out) => Ok(parse_listing(&out)),
        Err(e) => {
            let msg = e.to_string();
            Err(AppError::msg(if msg.contains("is not running") {
                "Start the container to list its files. Download and Upload still work on a known path.".to_string()
            } else if msg.contains("executable file not found")
                || msg.contains("no such file or directory: unknown")
            {
                "This image has no `ls` (a distroless or scratch image?), so its files can't be listed. Download and Upload still work on a known path.".to_string()
            } else {
                msg
            }))
        }
    }
}

/// `docker cp CONTAINER:PATH DEST_DIR`: copy a file or folder out.
#[tauri::command]
pub async fn container_download(
    app: AppHandle,
    id: String,
    path: String,
    dest_dir: String,
) -> Result<String> {
    let path = absolute(&path)?;
    let docker = app.state::<AppState>().docker().await?;
    let source = format!("{id}:{path}");
    let cmd = docker.cli(&["container", "cp", &source, dest_dir.trim()])?;
    process::output(cmd, Duration::from_secs(600)).await?;
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    Ok(std::path::Path::new(dest_dir.trim())
        .join(name)
        .to_string_lossy()
        .into_owned())
}

/// `docker cp SOURCE CONTAINER:DIR/` for each host file or folder.
#[tauri::command]
pub async fn container_upload(
    app: AppHandle,
    id: String,
    sources: Vec<String>,
    dir: String,
) -> Result<()> {
    let dir = absolute(&dir)?;
    let docker = app.state::<AppState>().docker().await?;
    let target = format!("{id}:{}/", dir.trim_end_matches('/'));
    for source in sources.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let cmd = docker.cli(&["container", "cp", source, &target])?;
        process::output(cmd, Duration::from_secs(600)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_coreutils_and_busybox_listings() {
        let out = "total 1016\n\
            -rw------- 1 0 0      0 May  4  2026 .pwd.lock\n\
            drwxr-xr-x 5 0 0   4096 May  1 10:02 X11\n\
            drwxr-xr-x    2 0        0             4096 Dec 14 10:00 a b\n\
            lrwxrwxrwx    1 0        0               13 Dec 14 10:00 l -> /etc/hostname\n\
            crw-rw-rw- 1 0 0 1, 3 Dec 11 06:20 null\n";
        let e = parse_listing(out);
        let names: Vec<&str> = e.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["X11", "a b", ".pwd.lock", "l", "null"]);

        assert_eq!(e[0].kind, "dir");
        assert_eq!(e[0].modified, "May  1 10:02");
        assert_eq!(e[2].size, Some(0));
        assert_eq!(e[2].modified, "May  4  2026");
        assert_eq!(e[3].kind, "link");
        assert_eq!(e[3].target.as_deref(), Some("/etc/hostname"));
        assert_eq!(e[4].kind, "other");
        assert_eq!(e[4].size, None);
    }

    #[test]
    fn requires_absolute_paths() {
        assert!(absolute("etc").is_err());
        assert_eq!(absolute(" /etc ").unwrap(), "/etc");
    }
}
