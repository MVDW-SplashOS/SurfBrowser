//! The user's lists in JSON files. One that cannot be read (damaged by a
//! full disk or a power cut, or edited by hand) is not an empty one: it is
//! never written over before a copy of it is kept (`<name>.damaged`).

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Where the copy of a damaged file goes.
pub fn damaged_copy(path: &Path) -> PathBuf {
    beside(path, ".damaged")
}

/// What the file holds; None: there is no file. An error: there is one, but
/// it cannot be read.
pub fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    serde_json::from_slice(&text).map(Some).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes the file, whole or not at all. A damaged one there is copied
/// first; when that fails, it stays and nothing is written.
pub fn write<T: Serialize + DeserializeOwned>(path: &Path, value: &T) -> Result<(), String> {
    if let Err(why) = read::<T>(path) {
        let copy = damaged_copy(path);
        std::fs::copy(path, &copy).map_err(|e| format!("{why}; cannot keep a copy: {e}"))?;
        log::warn!("{why}; the damaged file is kept as {}", copy.display());
    }
    let new = beside(path, ".new");
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        std::fs::rename(&new, path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("surf-json-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("list.json");
        assert_eq!(read::<Vec<u8>>(&path), Ok(None));
        write(&path, &vec![1u8]).unwrap();
        write(&path, &vec![1u8, 2]).unwrap();
        assert_eq!(read(&path), Ok(Some(vec![1u8, 2])));
        assert!(!damaged_copy(&path).exists());
        // cut off, empty, or something else than expected
        for text in ["[1, 2", "", "{}"] {
            std::fs::write(&path, text).unwrap();
            assert!(read::<Vec<u8>>(&path).unwrap_err().contains("list.json"));
            write(&path, &vec![3u8]).unwrap();
            assert_eq!(std::fs::read_to_string(damaged_copy(&path)).unwrap(), text);
            assert_eq!(read(&path), Ok(Some(vec![3u8])));
        }
        // no copy, no writing
        std::fs::remove_file(damaged_copy(&path)).unwrap();
        std::fs::create_dir(damaged_copy(&path)).unwrap();
        std::fs::write(&path, "[1, 2").unwrap();
        assert!(write(&path, &vec![3u8]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1, 2");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
