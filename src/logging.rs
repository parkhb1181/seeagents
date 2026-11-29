//! Structured logging: human-readable lines on stdout, JSON lines in a size-rotated
//! file under `<data dir>/logs/`.
//!
//! What may be logged: counts, durations, status codes, route paths, setting names,
//! error kinds. What must never be logged: transcript text, prompts, commands,
//! tokens, emails. Call sites follow that rule; as a second line of defence every
//! line written to the file passes the redaction rules first.

use crate::board::redact::redact_always;
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tracing_subscriber::{
    EnvFilter, Layer, fmt::MakeWriter, layer::SubscriberExt, util::SubscriberInitExt,
};

/// Rotate when the current file would grow past this size.
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
/// Rotated files kept next to the current one (`seeagents.log.1` .. `.5`).
pub const KEEP_ROTATED: usize = 5;

const WITHHELD: &str =
    "{\"level\":\"WARN\",\"message\":\"log line withheld: it matched a redaction rule\"}\n";

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    max_bytes: u64,
    keep: usize,
}

impl Inner {
    fn open(&mut self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.size = file.metadata().map(|m| m.len()).unwrap_or(0);
        self.file = Some(file);
        Ok(())
    }

    fn rotated(&self, index: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        let _ = std::fs::remove_file(self.rotated(self.keep));
        for index in (1..self.keep).rev() {
            let _ = std::fs::rename(self.rotated(index), self.rotated(index + 1));
        }
        if self.keep > 0 {
            let _ = std::fs::rename(&self.path, self.rotated(1));
        } else {
            let _ = std::fs::remove_file(&self.path);
        }
        self.open()
    }

    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            self.open()?;
        }
        if self.size > 0 && self.size + line.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        if let Some(file) = self.file.as_mut() {
            file.write_all(line)?;
            self.size += line.len() as u64;
        }
        Ok(())
    }
}

/// Append-only log file that rotates by size. Cloning shares the same file.
#[derive(Debug, Clone)]
pub struct LogFile {
    inner: Arc<Mutex<Inner>>,
}

impl LogFile {
    pub fn new(path: PathBuf) -> Self {
        Self::with_limits(path, MAX_LOG_BYTES, KEEP_ROTATED)
    }

    pub fn with_limits(path: PathBuf, max_bytes: u64, keep: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                path,
                file: None,
                size: 0,
                max_bytes: max_bytes.max(1),
                keep,
            })),
        }
    }

    /// Write one already-formatted line (a JSON object followed by `\n`).
    /// A line that the redaction rules would change is masked; if masking would break
    /// the JSON, the line is replaced by a fixed notice instead.
    pub fn write_line(&self, line: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(line);
        let masked = redact_always(&text);
        let safe: std::borrow::Cow<str> = if masked == text {
            text
        } else if serde_json::from_str::<serde_json::Value>(masked.trim_end()).is_ok() {
            let mut masked = masked;
            if !masked.ends_with('\n') {
                masked.push('\n');
            }
            masked.into()
        } else {
            WITHHELD.into()
        };
        match self.inner.lock() {
            Ok(mut inner) => inner.append(safe.as_bytes()),
            Err(poisoned) => poisoned.into_inner().append(safe.as_bytes()),
        }
    }
}

/// Writer handed to `tracing_subscriber` for one event.
pub struct LogLineWriter<'a>(&'a LogFile);

impl Write for LogLineWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Logging must never take the process down or surface as an error.
        let _ = self.0.write_line(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = LogLineWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        LogLineWriter(self)
    }
}

/// Path of the current log file inside a data directory.
pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("seeagents.log")
}

/// Install the global subscriber: stdout (when `stdout` is set) plus the rotating JSON
/// file when a data directory is given. Safe to call more than once and when another
/// subscriber is already installed (the desktop shell may own logging): later calls
/// are no-ops. Returns the log file path when file logging was requested.
pub fn init(data_dir: Option<&Path>, stdout: bool) -> Option<PathBuf> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("seeagents=info,tower_http=warn"));
    let path = data_dir.map(log_path);
    let file_layer = path.clone().map(|p| {
        tracing_subscriber::fmt::layer()
            .json()
            .with_ansi(false)
            .with_current_span(false)
            .with_span_list(false)
            .with_writer(LogFile::new(p))
    });
    let stdout_layer = stdout.then(|| tracing_subscriber::fmt::layer().with_target(false));
    let _ = tracing_subscriber::registry()
        .with(file_layer.map(|layer| layer.boxed()))
        .with(stdout_layer.map(|layer| layer.boxed()))
        .with(filter)
        .try_init();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("seeagents-log-{tag}-{}", uuid::Uuid::new_v4()))
            .join("logs")
            .join("seeagents.log")
    }

    #[test]
    fn rotates_by_size_and_keeps_a_bounded_number_of_files() {
        let path = temp_log("rotate");
        let log = LogFile::with_limits(path.clone(), 200, 2);
        let line = format!("{{\"message\":\"{}\"}}\n", "x".repeat(80));
        for _ in 0..12 {
            log.write_line(line.as_bytes()).unwrap();
        }
        let dir = path.parent().unwrap();
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["seeagents.log", "seeagents.log.1", "seeagents.log.2"]
        );
        for name in &names {
            assert!(std::fs::metadata(dir.join(name)).unwrap().len() <= 200);
        }
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn secrets_and_emails_never_reach_the_file() {
        let path = temp_log("redact");
        let log = LogFile::new(path.clone());
        log.write_line(b"{\"level\":\"INFO\",\"message\":\"board built\",\"sessions\":3}\n")
            .unwrap();
        // Masking keeps this line valid JSON.
        log.write_line(b"{\"message\":\"synced someone@example.org\"}\n")
            .unwrap();
        // Masking would break this one (the quotes of the value go away), so it is withheld.
        log.write_line(b"{\"message\":\"x\",\"api_key\":\"SYNTHETICSECRET123\"}\n")
            .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\"sessions\":3"));
        assert_eq!(lines[1], "{\"message\":\"synced [REDACTED]\"}");
        assert!(lines[2].contains("withheld"));
        assert!(
            !written.contains("someone@example.org") && !written.contains("SYNTHETICSECRET123")
        );
        for line in lines {
            assert!(serde_json::from_str::<serde_json::Value>(line).is_ok());
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn unwritable_location_is_not_an_error_for_callers() {
        // A path whose parent is a file can not be created; the writer swallows it.
        let base =
            std::env::temp_dir().join(format!("seeagents-log-file-{}", uuid::Uuid::new_v4()));
        std::fs::write(&base, "not a directory").unwrap();
        let log = LogFile::new(base.join("logs").join("seeagents.log"));
        let mut writer = log.make_writer();
        assert_eq!(writer.write(b"{}\n").unwrap(), 3);
        let _ = std::fs::remove_file(base);
    }
}
