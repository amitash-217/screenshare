//! Who an admin has let into which channel. Saved on every change.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default)]
pub struct Admissions {
    path: Option<PathBuf>,
    by_channel: BTreeMap<String, BTreeSet<String>>,
}

impl Admissions {
    /// No path: kept in memory only. A file that exists but cannot be read is an error, so it is never overwritten.
    pub fn load(path: Option<PathBuf>) -> std::io::Result<Self> {
        let mut by_channel = BTreeMap::new();
        if let Some(p) = &path {
            match std::fs::read(p) {
                Ok(bytes) => by_channel = serde_json::from_slice(&bytes).map_err(|e| std::io::Error::other(format!("{}: {e}", p.display())))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Self { path, by_channel })
    }

    pub fn has(&self, channel: &str, member: &str) -> bool {
        self.by_channel.get(channel).is_some_and(|m| m.contains(member))
    }

    pub fn list(&self, channel: &str) -> Vec<String> {
        self.by_channel.get(channel).map(|m| m.iter().cloned().collect()).unwrap_or_default()
    }

    pub fn set(&mut self, channel: &str, member: &str, admitted: bool) {
        let members = self.by_channel.entry(channel.into()).or_default();
        if admitted { members.insert(member.into()); } else { members.remove(member); }
        if let Err(e) = self.save() { tracing::warn!("admissions not saved, they will be lost at restart: {e}"); }
    }

    /// Write a new file and rename it over the old one, so a crash cannot leave half a list.
    fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.by_channel)?)?;
        std::fs::rename(&tmp, path)
    }
}
