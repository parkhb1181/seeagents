//! Recent desktop responsiveness transitions, retained across a forced restart.
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unresponsive {
    pub native: bool,
    pub renderer: bool,
    pub backend: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Observation {
    at: i64,
    #[serde(flatten)]
    stalled: Unresponsive,
}

pub fn recent(dir: &Path) -> Vec<Observation> {
    std::fs::read(dir.join("responsiveness.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn record(dir: &Path, stalled: Unresponsive) -> io::Result<()> {
    let mut records = recent(dir);
    records.push(Observation {
        at: chrono::Utc::now().timestamp_millis(),
        stalled,
    });
    let start = records.len().saturating_sub(32);
    crate::store::write_private(
        &dir.join("responsiveness.json"),
        &serde_json::to_vec(&records[start..])?,
    )
}
