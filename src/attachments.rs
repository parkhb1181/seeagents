//! Images attached to a message (from the desktop composer or a phone): saved under
//! `<data dir>/attachments/<random>.<ext>` and handed to the agent as a file path.
//!
//! Only PNG / JPEG / GIF / WebP, checked by their first bytes (not the name or the claimed
//! type), at most 10 MB, file mode 0600, server-chosen names. Files older than seven days
//! are removed at start-up.

use base64::Engine;
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime},
};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const KEEP_FOR: Duration = Duration::from_secs(7 * 86_400);

fn dir() -> &'static OnceLock<PathBuf> {
    static D: OnceLock<PathBuf> = OnceLock::new();
    &D
}

/// Use `<data_dir>/attachments` and drop week-old files.
pub fn init(data_dir: &Path) {
    let d = data_dir.join("attachments");
    if let Ok(entries) = std::fs::read_dir(&d) {
        let cutoff = SystemTime::now() - KEEP_FOR;
        for e in entries.flatten() {
            if e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t < cutoff)
            {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = dir().set(d);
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
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.{ext}", uuid::Uuid::new_v4()));
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&path).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// `POST /api/attachments`
pub fn save(data_b64: &str) -> Result<PathBuf, String> {
    let d = dir().get().ok_or("not_ready")?;
    save_in(d, data_b64)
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
