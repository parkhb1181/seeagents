//! Claude's title records can be anywhere in a transcript (and a rename may
//! precede many turns). Scan once, then only read complete appended records.
//! Keep only redacted title strings, not messages or raw JSON.
use super::{
    format_title, str_field,
    tokens::file_identity,
    transcript::{CappedLine, read_line_capped},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Clone, Default)]
pub(super) struct ClaudeTitles {
    pub custom: String,
    pub ai: String,
    pub summary: String,
}

impl ClaudeTitles {
    fn add(&mut self, record: &Value, session_id: &str) {
        // Forked Claude logs can include title records from their parent.
        // Older summary records don't carry sessionId and are still supported.
        let recorded_id = str_field(record, "sessionId");
        if !recorded_id.is_empty() && recorded_id != session_id {
            return;
        }
        let (slot, key) = match str_field(record, "type") {
            "custom-title" => (&mut self.custom, "customTitle"),
            "ai-title" => (&mut self.ai, "aiTitle"),
            "summary" => (&mut self.summary, "summary"),
            _ => return,
        };
        let title = format_title(str_field(record, key));
        if !title.is_empty() {
            *slot = title;
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Entry {
    len: u64,
    modified: Option<SystemTime>,
    identity: Option<(u64, u64)>,
    consumed: u64,
    skipping: bool,
    titles: ClaudeTitles,
}

pub(super) fn cache() -> &'static Mutex<HashMap<PathBuf, Entry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Entry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn clear_cache() {
    if let Ok(mut cache) = cache().lock() {
        cache.clear();
    }
}

pub(super) fn claude_titles(path: &Path) -> ClaudeTitles {
    // Most files did not change: a look at the metadata is cheaper than opening them.
    if let Ok(meta) = std::fs::metadata(path)
        && let Ok(cache) = cache().lock()
        && let Some(entry) = cache.get(path)
        && (entry.len, entry.modified, entry.identity)
            == (meta.len(), meta.modified().ok(), file_identity(&meta))
    {
        return entry.titles.clone();
    }
    let Ok(mut file) = File::open(path) else {
        return ClaudeTitles::default();
    };
    let Ok(meta) = file.metadata() else {
        return ClaudeTitles::default();
    };
    let (len, modified, identity) = (meta.len(), meta.modified().ok(), file_identity(&meta));
    let mut entry = cache()
        .lock()
        .ok()
        .and_then(|c| c.get(path).cloned())
        .unwrap_or_default();
    if entry.identity == identity && entry.len == len && entry.modified == modified {
        return entry.titles;
    }
    // A replacement/truncation must not inherit names from the old transcript.
    if entry.identity != identity || len <= entry.len {
        entry = Entry::default();
    }
    if file.seek(SeekFrom::Start(entry.consumed)).is_err() {
        return entry.titles;
    }
    let mut reader = BufReader::new(file.take(len.saturating_sub(entry.consumed)));
    let mut line = Vec::new();
    let session_id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    // Only title metadata records are parsed. The allocation is capped even if a
    // conversation contains a huge tool result or pasted file.
    while let Ok(Some(found)) = read_line_capped(&mut reader, &mut line, 1024 * 1024) {
        match found {
            CappedLine::Complete(n) => {
                entry.consumed += n as u64;
                if !std::mem::take(&mut entry.skipping)
                    && std::str::from_utf8(&line).is_ok_and(|text| {
                        ["custom-title", "ai-title", "\"summary\""]
                            .iter()
                            .any(|key| text.contains(key))
                    })
                    && let Ok(record) = serde_json::from_slice::<Value>(&line)
                {
                    entry.titles.add(&record, session_id);
                }
            }
            CappedLine::Oversized(n) => {
                entry.consumed += n as u64;
                entry.skipping = false;
            }
            CappedLine::Partial { read, over } => {
                if over || entry.skipping {
                    entry.consumed += read as u64;
                    entry.skipping = true;
                }
                break;
            }
        }
    }
    (entry.len, entry.modified, entry.identity) = (len, modified, identity);
    let result = entry.titles.clone();
    if let Ok(mut cache) = cache().lock() {
        if cache.len() >= 20_000 && !cache.contains_key(path) {
            return result;
        }
        cache.insert(path.to_owned(), entry);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn ignores_partial_and_oversized_records_and_recovers_on_append() {
        let path =
            std::env::temp_dir().join(format!("seeagents-title-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"{\"type\":\"ai-title\",\"aiTitle\":\"complete\"}\n{\"type\":\"custom-title\",\"customTitle\":\"par").unwrap();
        assert_eq!(claude_titles(&path).ai, "complete");
        assert!(claude_titles(&path).custom.is_empty());
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"tial\"}\n").unwrap();
        assert_eq!(claude_titles(&path).custom, "partial");
        file.write_all(&vec![b'x'; 2 * 1024 * 1024]).unwrap();
        assert_eq!(claude_titles(&path).custom, "partial");
        file.write_all(b"\n{\"type\":\"custom-title\",\"customTitle\":\"next\"}\n")
            .unwrap();
        assert_eq!(claude_titles(&path).custom, "next");
        drop(file);
        std::fs::remove_file(path).unwrap();
    }
}
