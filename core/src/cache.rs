use std::fs;
use std::path::{Path, PathBuf};

use crate::models::Result;

/// Flat on-disk cache. Keys are hex-encoded so any source-provided
/// path/tag characters are safe, and every read is local-only.
#[derive(Clone, Debug)]
pub struct DiskCache {
    root: PathBuf,
}

impl DiskCache {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        Ok(Self {
            root: root.as_ref().to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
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
        Ok(path)
    }
}
