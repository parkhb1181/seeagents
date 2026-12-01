//! Images attached to a message (from the desktop composer or a phone): saved under
//! `<data dir>/attachments/<random>.<ext>` and handed to the agent as a file path.
//!
//! Only PNG / JPEG / GIF / WebP, checked by their first bytes (not the name or the claimed
//! type), at most 10 MB, file mode 0600, server-chosen names. Files older than seven days
//! are removed at start-up.

use base64::Engine;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const KEEP_FOR: Duration = Duration::from_secs(7 * 86_400);

/// Only prune the exact kind of basename this server issues (`<uuid v4>.<ext>`).
fn attachment_name(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    uuid::Uuid::parse_str(stem).is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == stem)
        && matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("png" | "jpg" | "gif" | "webp")
        )
}

/// The attachments folder as a real directory: a link there (to somewhere else on the
/// disk) is refused, so uploads and the clean-up never act outside the data directory.
fn real_dir(dir: &Path) -> io::Result<PathBuf> {
    let dir = std::path::absolute(dir)?;
    if fs::symlink_metadata(&dir)?.is_dir() {
        Ok(dir)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "attachments is not a directory",
        ))
    }
}

/// Drop week-old attachments from this server's data directory.
pub fn init(data_dir: &Path) {
    let Ok(dir) = real_dir(&data_dir.join("attachments")) else {
        return;
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let cutoff = SystemTime::now() - KEEP_FOR;
    for e in entries.flatten() {
        // `DirEntry::metadata` does not follow links: only our own old files go.
        if attachment_name(Path::new(&e.file_name()))
            && e.metadata()
                .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t < cutoff))
        {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// The file extension for these bytes, if they are an image we accept.
pub fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Save base64 image data; returns the absolute path.
pub fn save_in(dir: &Path, data_b64: &str) -> Result<PathBuf, String> {
    let raw = data_b64.trim();
    // Accept a `data:image/png;base64,` prefix from the browser.
    let raw = raw.split_once(";base64,").map_or(raw, |(_, d)| d);
    if raw.len() > MAX_BYTES / 3 * 4 + 8 {
        return Err("too_big".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|_| "bad_data")?;
    if bytes.len() > MAX_BYTES {
        return Err("too_big".into());
    }
    let ext = image_kind(&bytes).ok_or("not_an_image")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dir = real_dir(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.{ext}", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(&path).map_err(|e| e.to_string())?;
    if let Err(e) = file.write_all(&bytes) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e.to_string());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_1PX: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    #[test]
    fn saves_real_images_only() {
        let dir = std::env::temp_dir().join(format!("seeagents-att-{}", uuid::Uuid::new_v4()));
        let p = save_in(&dir, PNG_1PX).unwrap();
        assert_eq!(p.extension().unwrap(), "png");
        assert!(p.starts_with(&dir));
        let with_prefix = save_in(&dir, &format!("data:image/png;base64,{PNG_1PX}")).unwrap();
        assert_ne!(p, with_prefix);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let script = base64::engine::general_purpose::STANDARD.encode(b"#!/bin/sh\nrm -rf ~\n");
        assert_eq!(save_in(&dir, &script).unwrap_err(), "not_an_image");
        assert_eq!(save_in(&dir, "%%%").unwrap_err(), "bad_data");
        let huge = "A".repeat(MAX_BYTES / 3 * 4 + 100);
        assert_eq!(save_in(&dir, &huge).unwrap_err(), "too_big");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cleanup_keeps_unrelated_old_files() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = root.join("attachments");
        let image = save_in(&dir, PNG_1PX).unwrap();
        let unrelated = dir.join("notes.png");
        File::create(&unrelated).unwrap();
        for path in [&image, &unrelated] {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::now() - 2 * KEEP_FOR)
                .unwrap();
        }
        init(&root);
        assert!(unrelated.is_file());
        assert!(!image.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn directory_links_cannot_redirect_uploads_or_cleanup() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let outside = root.join("other");
        let old = save_in(&outside, PNG_1PX).unwrap();
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - 2 * KEEP_FOR)
            .unwrap();
        let dir = root.join("attachments");
        symlink(&outside, &dir).unwrap();
        init(&root);
        assert!(old.is_file());
        assert!(save_in(&dir, PNG_1PX).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recognises_the_four_formats() {
        assert_eq!(image_kind(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(image_kind(b"GIF89a...."), Some("gif"));
        assert_eq!(image_kind(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(
            image_kind(b"<svg"),
            None,
            "SVG can carry scripts: not accepted"
        );
    }
}
