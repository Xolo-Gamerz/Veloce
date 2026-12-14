// Keep the previous installation readable. Only Sondle files are writable.
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Document {
    Library,
    Session,
}

impl Document {
    fn limit(self) -> u64 {
        match self {
            Self::Library => super::MAX_LIBRARY_BYTES,
            Self::Session => 16 * 1024 * 1024,
        }
    }

    fn supported(self, value: &Value) -> bool {
        match self {
            Self::Library => {
                matches!(value["version"].as_u64(), Some(1 | 2))
                    && value["likes"].is_array()
                    && ["playlists", "history", "collections", "recent_searches"]
                        .iter()
                        .all(|key| value.get(*key).is_none_or(Value::is_array))
            }
            Self::Session => {
                value["version"] == 1
                    && value["upcoming"].is_array()
                    && (value["current"].is_null() || value["current"].is_object())
            }
        }
    }

    pub(super) fn load(self, path: &Path, migrate: bool) -> io::Result<Option<Value>> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if migrate
                    && let Some(parent) = path.parent()
                    && parent.ends_with("Sondle")
                    && let (Some(root), Some(name)) = (parent.parent(), path.file_name())
                {
                    return self.load(&root.join("Veloce").join(name), false);
                }
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        let mut bytes = Vec::new();
        file.take(self.limit() + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > self.limit() {
            return Err(io::Error::other("storage limit exceeded"));
        }
        let value = serde_json::from_slice(&bytes)?;
        if !self.supported(&value) {
            return Err(io::Error::other("unsupported storage format"));
        }
        Ok(Some(value))
    }

    pub(super) fn save(self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() as u64 > self.limit() {
            return Err(io::Error::other("storage limit exceeded"));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // A stale temporary file or a second instance cannot be truncated.
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = File::create_new(&temp)?;
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_preserves_legacy_and_rejects_corrupt_or_future_data() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("sondle-test-{}", std::process::id()));
        fs::create_dir(&root)?;
        let old = root.join("Veloce/library.json");
        let new = root.join("Sondle/library.json");
        let library = Document::Library;
        let legacy = br#"{"version":2,"likes":[],"volume":0.3}"#;
        library.save(&old, legacy)?;
        assert!(library.load(&new, false)?.is_none());
        assert_eq!(library.load(&new, true)?.unwrap()["volume"], 0.3);
        library.save(&new, br#"{"version":2,"likes":[],"volume":0.8}"#)?;
        assert_eq!(library.load(&new, true)?.unwrap()["volume"], 0.8);
        for invalid in [
            "{",
            r#"{"version":3,"likes":[]}"#,
            r#"{"version":2,"likes":0}"#,
        ] {
            fs::write(&new, invalid)?;
            assert!(library.load(&new, true).is_err());
            assert_eq!(fs::read_to_string(&new)?, invalid);
        }
        assert_eq!(fs::read(&old)?, legacy);
        fs::remove_dir_all(root)
    }
}
