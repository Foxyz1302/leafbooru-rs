use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::models::Result;

/// Default cap for the on-disk media cache: videos dominate it, and an
/// unbounded cache turns into gigabytes of disk. If the cache directory is on
/// tmpfs, those pages are swapped into zram and become resident RAM; see
/// `docs/22-MEMORY-AND-CACHE.md`.
pub const DEFAULT_CACHE_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Flat on-disk cache. Keys are hex-encoded so any source-provided
/// path/tag characters are safe, and every read is local-only.
///
/// Inserts evict the oldest entries (by mtime) once the total exceeds
/// [`DiskCache::limit_bytes`]. The entry that was just written is never
/// evicted, so a single oversized video still gets a usable path.
#[derive(Clone, Debug)]
pub struct DiskCache {
    root: PathBuf,
    limit_bytes: u64,
}

impl DiskCache {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        Self::with_limit(root, DEFAULT_CACHE_LIMIT_BYTES)
    }

    pub fn with_limit(root: impl AsRef<Path>, limit_bytes: u64) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        Ok(Self {
            root: root.as_ref().to_path_buf(),
            limit_bytes,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn limit_bytes(&self) -> u64 {
        self.limit_bytes
    }

    fn hex(key: &str) -> String {
        let mut out = String::with_capacity(key.len() * 2);
        for b in key.bytes() {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    pub fn path_for(&self, key: &str) -> PathBuf {
        let ext = key
            .rsplit_once('.')
            .map(|(_, ext)| ext)
            .filter(|ext| {
                !ext.is_empty()
                    && ext.len() <= 5
                    && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        self.root.join(format!("{}.{ext}", Self::hex(key)))
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        fs::read(self.path_for(key)).ok()
    }

    pub fn put(&self, key: &str, bytes: &[u8]) -> Result<PathBuf> {
        let path = self.path_for(key);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        self.prune(&path);
        Ok(path)
    }

    /// Evict least-recently-used entries until the cache is back under the
    /// limit (with 10 % hysteresis so every insert does not trigger a sweep).
    /// Best effort: failures leave the cache over budget rather than losing
    /// media the caller is about to use.
    fn prune(&self, keep: &Path) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        let mut files = Vec::new();
        let mut total = 0_u64;
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("tmp") {
                continue;
            }
            total = total.saturating_add(metadata.len());
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            files.push((modified, metadata.len(), path));
        }
        if total <= self.limit_bytes {
            return;
        }
        files.sort_by_key(|(modified, _, _)| *modified);
        let target = self.limit_bytes / 10 * 9;
        for (_, len, path) in files {
            if total <= target {
                break;
            }
            if path == keep {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("leafbooru-cache-{name}-{nanos}"))
    }

    #[test]
    fn inserts_evict_the_oldest_entries_over_the_limit() {
        let cache = DiskCache::with_limit(temp_root("evict"), 100).unwrap();
        cache.put("first.bin", &[1; 60]).unwrap();
        // mtime ordering is what LRU eviction relies on; make it unambiguous.
        std::thread::sleep(Duration::from_millis(20));
        cache.put("second.bin", &[2; 60]).unwrap();

        assert_eq!(cache.get("first.bin"), None, "oldest entry should be evicted");
        assert_eq!(cache.get("second.bin"), Some(vec![2; 60]));
    }

    #[test]
    fn the_entry_just_written_is_never_evicted() {
        let cache = DiskCache::with_limit(temp_root("oversized"), 100).unwrap();
        cache.put("huge.bin", &[3; 250]).unwrap();

        assert_eq!(cache.get("huge.bin"), Some(vec![3; 250]));
    }
}
