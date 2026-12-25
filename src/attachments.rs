//! Files attached to a message (from the desktop composer or a phone): saved under
//! `<data dir>/attachments/<random>.<ext>` and handed to the agent as a file path.
//!
//! Image previews accept PNG / JPEG / GIF / WebP, checked by their first bytes (not the claimed
//! type), at most 10 MB, file mode 0600, server-chosen names. Files older than seven days
//! are removed at start-up.

use base64::Engine;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const KEEP_FOR: Duration = Duration::from_secs(7 * 86_400);

/// Only preview the exact kind of image basename this server issues (`<uuid v4>.<ext>`).
pub fn attachment_name(path: &Path) -> bool {
    if path.components().count() != 1 || path.file_name() != Some(path.as_os_str()) {
        return false;
    }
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
        if (attachment_name(Path::new(&e.file_name()))
            || e.file_name().to_str().is_some_and(document_name))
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

/// Read only server-issued image names and return a bounded preview for desktop and phone.
pub fn preview(dir: &Path, name: &str) -> Option<String> {
    let name = Path::new(name);
    if !attachment_name(name) {
        return None;
    }
    let dir = real_dir(dir).ok()?.canonicalize().ok()?;
    thumbnail(&dir, name, Some(name.extension()?.to_str()?))
}

/// A recorded project directory can contain arbitrary filenames, unlike attachments.
pub fn session_preview(cwd: &Path, path: &Path) -> Option<String> {
    let dir = preview_dir(cwd)?;
    // Refused before anything is looked up: on Windows even asking about a network
    // path contacts its host.
    if (path.has_root() || path.is_absolute()) && !path.starts_with(cwd) && !path.starts_with(&dir)
    {
        return None;
    }
    thumbnail(&dir, path, None)
}

fn preview_dir(cwd: &Path) -> Option<PathBuf> {
    if !cwd.is_absolute() {
        return None;
    }
    let dir = cwd.canonicalize().ok()?;
    // The home folder, or one that holds it (`/Users`, `/`), is no project.
    if !dir.is_dir() || dirs::home_dir()?.canonicalize().ok()?.starts_with(&dir) {
        return None;
    }
    Some(dir)
}

/// Walk the resolved path one component at a time. A directory exchanged for
/// a link after canonicalization must not redirect the open outside the project.
#[cfg(unix)]
fn open_image(path: &Path) -> Option<File> {
    use std::os::unix::{
        ffi::OsStrExt,
        io::{AsRawFd, FromRawFd},
    };
    let mut file = File::open("/").ok()?;
    let mut parts = path.strip_prefix("/").ok()?.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return None;
        };
        let name = std::ffi::CString::new(name.as_bytes()).ok()?;
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: the directory and NUL-terminated name live through openat.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        // SAFETY: openat returned a new descriptor owned only by this File.
        file = unsafe { File::from_raw_fd(fd) };
    }
    Some(file)
}

#[cfg(windows)]
fn open_image(path: &Path) -> Option<File> {
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, GetFinalPathNameByHandleW,
    };
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    // Check the handle itself before reading in case an ancestor became a junction.
    let mut buf = vec![0u16; 32768];
    // SAFETY: the handle is live and the buffer holds the advertised number of WCHARs.
    let n = unsafe {
        GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
    } as usize;
    buf.get(..n)?
        .iter()
        .copied()
        .eq(path.as_os_str().encode_wide())
        .then_some(file)
}

fn thumbnail(dir: &Path, path: &Path, expected: Option<&str>) -> Option<String> {
    let path = dir.join(path);
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let path = path.canonicalize().ok()?;
    if !path.starts_with(dir) {
        return None;
    }
    let file = open_image(&path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let kind = image_kind(&bytes)?;
    if bytes.len() > MAX_BYTES || expected.is_some_and(|ext| ext != kind) {
        return None;
    }
    let mut reader = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let thumb = img
        .thumbnail(img.width().min(384), img.height().min(288))
        .to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&thumb)
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg)
    ))
}

pub(crate) fn document_name(name: &str) -> bool {
    name.split_once("--").is_some_and(|(id, label)| {
        !label.is_empty()
            && uuid::Uuid::parse_str(id)
                .is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == id)
    })
}

/// An attachment named by a message whose file is gone.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Missing {
    pub name: String,
    /// Its place among the message's attachments, from 1.
    pub index: usize,
}

/// The attachments of `prompt` that are no longer in `dir`. Only the lines the composer
/// puts at the end count (`attachmentLines` in the web UI), not ones quoted in the text,
/// and only files this server saved itself.
pub fn missing(dir: &Path, prompt: &str) -> Vec<Missing> {
    let Ok(dir) = std::path::absolute(dir) else {
        return Vec::new();
    };
    let path = |line: &str| {
        let line = line.trim().strip_suffix(']')?;
        line.strip_prefix("[Attached file: ")
            .or_else(|| line.strip_prefix("[Attached image: "))
            .map(PathBuf::from)
    };
    let mut paths: Vec<PathBuf> = prompt.trim_end().lines().rev().map_while(path).collect();
    paths.reverse();
    paths
        .iter()
        .enumerate()
        .filter(|(_, path)| path.parent() == Some(&dir))
        .filter_map(|(i, path)| {
            let name = path.file_name()?.to_str()?;
            let ours = attachment_name(Path::new(name)) || document_name(name);
            (ours && matches!(path.try_exists(), Ok(false))).then(|| Missing {
                name: name.to_owned(),
                index: i + 1,
            })
        })
        .collect()
}

/// Keep a recognizable basename for the agent while choosing a unique location.
pub fn save_document(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.len() > MAX_BYTES {
        return Err("too_big".into());
    }
    let mut label = String::new();
    for c in name.chars() {
        if label.len() + c.len_utf8() > 200 {
            break;
        }
        label.push(if c.is_control() || r#"<>:"/\|?*[]"#.contains(c) {
            '_'
        } else {
            c
        });
    }
    let label = label.trim().trim_end_matches('.');
    if label.is_empty() {
        return Err("invalid_filename".into());
    }
    write_attachment(dir, format!("{}--{label}", uuid::Uuid::new_v4()), bytes)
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
    write_attachment(dir, format!("{}.{ext}", uuid::Uuid::new_v4()), &bytes)
}

fn write_attachment(dir: &Path, name: String, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dir = real_dir(dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file: File = opts.open(&path).map_err(|e| e.to_string())?;
    if let Err(e) = file.write_all(bytes) {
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
    fn previews_only_issued_raster_attachments() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let name = format!("{}.png", uuid::Uuid::new_v4());
        fs::create_dir(&dir).unwrap();
        let path = dir.join(&name);
        image::RgbImage::new(500, 200).save(&path).unwrap();
        let data = preview(&dir, &name).unwrap();
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(data.strip_prefix("data:image/jpeg;base64,").unwrap())
            .unwrap();
        let image = image::load_from_memory(&jpeg).unwrap();
        assert_eq!(image.width(), 384);
        assert!(image.height() < 200);
        assert!(preview(&dir, path.to_str().unwrap()).is_none());
        assert!(preview(&dir, &format!("../{name}")).is_none());
        #[cfg(unix)]
        {
            let link = format!("{}.png", uuid::Uuid::new_v4());
            std::os::unix::fs::symlink(&path, dir.join(&link)).unwrap();
            assert!(preview(&dir, &link).is_none());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_preview_only_decodes_bounded_images_in_the_recorded_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("project");
        fs::create_dir_all(dir.join("out")).unwrap();
        let path = dir.join("out/chart.png");
        image::RgbImage::new(5, 3).save(&path).unwrap();
        let data = session_preview(&dir, Path::new("out/chart.png")).unwrap();
        assert!(data.starts_with("data:image/jpeg;base64,"));
        assert_eq!(session_preview(&dir, &path), Some(data));
        let other = tmp.path().join("other.png");
        fs::copy(&path, &other).unwrap();
        for bad in [other.as_path(), Path::new("../other.png"), Path::new("out")] {
            assert!(session_preview(&dir, bad).is_none());
        }
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        assert!(session_preview(&dir, &path).is_none());
        fs::write(&path, b"<svg/>").unwrap();
        assert!(session_preview(&dir, &path).is_none());
        fs::write(&path, b"GIF89a broken").unwrap();
        assert!(session_preview(&dir, &path).is_none());
    }

    #[test]
    fn session_preview_refuses_broad_or_missing_folders() {
        let tmp = tempfile::tempdir().unwrap();
        for broad in dirs::home_dir().unwrap().ancestors() {
            assert!(preview_dir(broad).is_none(), "{}", broad.display());
        }
        assert_eq!(preview_dir(tmp.path()), tmp.path().canonicalize().ok());
        assert!(preview_dir(&tmp.path().join("missing")).is_none());
        assert!(preview_dir(Path::new("")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn session_preview_refuses_links_and_never_blocks_on_a_fifo() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("project");
        fs::create_dir(&dir).unwrap();
        let outside = tmp.path().join("chart.png");
        image::RgbImage::new(1, 1).save(&outside).unwrap();
        symlink(&outside, dir.join("link.png")).unwrap();
        symlink(tmp.path(), dir.join("out")).unwrap();
        for name in ["link.png", "out/chart.png"] {
            let path = dir.join(name);
            assert!(session_preview(&dir, &path).is_none());
            // Even if the link appeared only after the containment check.
            assert!(open_image(&path).is_none());
        }
        let fifo = dir.join("pipe.png");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a valid C string in this test's private directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            assert!(session_preview(&dir, &fifo).is_none());
            tx.send(open_image(&fifo)).unwrap();
        });
        let opened = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(opened.is_none_or(|file| !file.metadata().unwrap().is_file()));
    }

    #[test]
    fn only_files_attached_to_the_message_are_looked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("attachments");
        let image = save_in(&dir, PNG_1PX).unwrap();
        let line = |path: &Path| format!("[Attached image: {}]", path.display());
        let gone = dir.join(format!("{}.png", uuid::Uuid::new_v4()));
        let names = |prompt: &str| -> Vec<usize> {
            missing(&dir, prompt).into_iter().map(|m| m.index).collect()
        };
        let (kept, lost) = (line(&image), line(&gone));
        assert_eq!(names(&format!("look\n\n{kept}\n{lost}\n")), [2]);
        assert_eq!(names(&lost), [1]);
        // Quoted in the text, another folder, or not a name given here.
        assert!(names(&format!("{lost}\nwhat was this?")).is_empty());
        assert!(names(&format!("{lost}\n\n{kept}")).is_empty());
        for path in ["/elsewhere/attachments", "notes.png"] {
            let path = dir.join(path).join(gone.file_name().unwrap());
            assert!(names(&line(&path)).is_empty());
        }
        assert!(names(&line(&dir.join("notes.png"))).is_empty());
        // The whole folder is gone.
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names(&kept), [1]);
    }

    #[test]
    fn cleanup_keeps_unrelated_old_files() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = root.join("attachments");
        let image = save_in(&dir, PNG_1PX).unwrap();
        let document = save_document(&dir, "문서/보고서.pdf", b"pdf data").unwrap();
        assert_eq!(document.parent(), Some(dir.as_path()));
        let name = document.file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("--문서_보고서.pdf"));
        assert!(document_name(name));
        assert!(preview(&dir, name).is_none());
        assert_eq!(fs::read(&document).unwrap(), b"pdf data");
        let unrelated = dir.join("notes.png");
        File::create(&unrelated).unwrap();
        for path in [&image, &document, &unrelated] {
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
        assert!(!document.exists());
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
