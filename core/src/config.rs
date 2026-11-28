//! Persisted user settings: selected source, last query and per-source
//! credentials. Kept UI-agnostic so every shell shares one file format.
//!
//! The file lives at `$XDG_CONFIG_HOME/leafbooru/config.json` (falling back to
//! `~/.config/leafbooru/config.json`) and is written atomically with `0600`
//! permissions on Unix. Credentials are plain text on disk (the same approach
//! as the Flutter app's Hive `booru_auth` box); the login state itself is not
//! persisted.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{CoreError, Result};

pub const SOURCE_FIXTURE: &str = "fixture";
pub const SOURCE_GELBOORU: &str = "gelbooru";
pub const SOURCE_SANKAKU: &str = "sankaku";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredAccount {
    pub user: String,
    pub key: String,
}

impl StoredAccount {
    pub fn is_empty(&self) -> bool {
        self.user.trim().is_empty() && self.key.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredSettings {
    /// `fixture`, `gelbooru` or `sankaku`.
    pub source: String,
    /// Last submitted query, restored into the search field on startup.
    pub query: String,
    pub gelbooru: StoredAccount,
    pub sankaku: StoredAccount,
    /// Video player volume, 0..=100. The UI clamps input; the file stores
    /// whatever it is given so a round trip never loses the user's value.
    pub video_volume: u8,
    pub video_muted: bool,
    pub video_loop: bool,
    /// Show the diagnostic performance overlay (UI/video frame pacing).
    pub perf_hud: bool,
    /// Grid layout: `waterfall` (masonry) or `justified` (full-width rows).
    pub grid_layout: String,
    /// Desktop: ease wheel scrolling instead of applying deltas instantly.
    pub smooth_scroll: bool,
    /// Desktop: left-button drag scrolls the grid.
    pub drag_scroll: bool,
    /// Justified layout target row height in logical px (140-360).
    pub justified_row_height: u32,
    /// Waterfall maximum tile width in logical px (160-420).
    pub waterfall_tile_width: u32,
    /// Blurred tile thumbnails behind the tag/info chips (frosted glass).
    pub frosted_tags: bool,
}

impl Default for StoredSettings {
    fn default() -> Self {
        Self {
            source: SOURCE_FIXTURE.to_owned(),
            query: String::new(),
            gelbooru: StoredAccount::default(),
            sankaku: StoredAccount::default(),
            video_volume: 100,
            video_muted: false,
            video_loop: false,
            perf_hud: false,
            grid_layout: "waterfall".to_owned(),
            smooth_scroll: true,
            drag_scroll: false,
            justified_row_height: 220,
            waterfall_tile_width: 280,
            frosted_tags: true,
        }
    }
}

impl StoredSettings {
    pub fn account(&self, source: &str) -> &StoredAccount {
        match source {
            SOURCE_GELBOORU => &self.gelbooru,
            SOURCE_SANKAKU => &self.sankaku,
            _ => &self.gelbooru,
        }
    }

    pub fn account_mut(&mut self, source: &str) -> &mut StoredAccount {
        match source {
            SOURCE_GELBOORU => &mut self.gelbooru,
            SOURCE_SANKAKU => &mut self.sankaku,
            _ => &mut self.gelbooru,
        }
    }
}

pub fn config_path() -> PathBuf {
    // Android has no XDG dirs and HOME may be unset; the host passes its
    // app-private files directory through this variable before first use.
    if let Some(dir) = std::env::var_os("LEAFBOORU_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return dir.join("config.json");
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("leafbooru").join("config.json")
}

/// Directory for downloadable media and thumbnails.
///
/// `LEAFBOORU_CACHE_DIR` overrides it (the Android host points this at the
/// app's private cache directory). Desktop defaults to
/// `$XDG_CACHE_HOME/leafbooru/media` and **must not** fall back to
/// `temp_dir()`: on most Linux desktops `/tmp` is a tmpfs whose pages the
/// kernel swaps into zram, so a multi-gigabyte video cache silently becomes
/// resident RAM. See `docs/22-MEMORY-AND-CACHE.md`.
pub fn media_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LEAFBOORU_CACHE_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return dir;
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache"))
        })
        .unwrap_or_else(|| PathBuf::from(".cache"));
    base.join("leafbooru").join("media")
}

/// Small JSON cache of Gelbooru tag name -> type id, kept next to the media
/// directory (not inside it, so the media LRU never treats it as media).
pub fn tag_type_cache_path() -> PathBuf {
    let media = media_cache_dir();
    media
        .parent()
        .map(|dir| dir.join("gelbooru-tag-types.json"))
        .unwrap_or_else(|| media.join("gelbooru-tag-types.json"))
}

pub fn load_settings() -> StoredSettings {
    load_settings_from(&config_path())
}

/// Missing or unreadable files fall back to defaults; a corrupt settings file
/// must never stop the app from starting.
pub fn load_settings_from(path: &Path) -> StoredSettings {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &StoredSettings) -> Result<PathBuf> {
    save_settings_to(&config_path(), settings)
}

pub fn save_settings_to(path: &Path, settings: &StoredSettings) -> Result<PathBuf> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let json = serde_json::to_vec_pretty(settings)
        .map_err(|err| CoreError::Config(err.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn temp_path() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("leafbooru-settings-{nanos}"))
            .join("config.json")
    }

    #[test]
    fn settings_round_trip_per_source_accounts() {
        let path = temp_path();
        let mut settings = StoredSettings::default();
        settings.source = SOURCE_SANKAKU.to_owned();
        settings.query = "rating:s".to_owned();
        settings.sankaku = StoredAccount {
            user: "user@example.invalid".to_owned(),
            key: "secret".to_owned(),
        };
        settings.gelbooru = StoredAccount {
            user: "42".to_owned(),
            key: "abcdef".to_owned(),
        };
        save_settings_to(&path, &settings).unwrap();
        let loaded = load_settings_from(&path);
        assert_eq!(loaded, settings);
        assert_eq!(loaded.account(SOURCE_SANKAKU).user, "user@example.invalid");
        assert_eq!(loaded.account(SOURCE_GELBOORU).key, "abcdef");
        assert!(!loaded.account(SOURCE_GELBOORU).is_empty());
    }

    #[test]
    fn missing_or_corrupt_settings_fall_back_to_defaults() {
        let missing = temp_path();
        assert_eq!(load_settings_from(&missing), StoredSettings::default());

        let corrupt = temp_path();
        fs::create_dir_all(corrupt.parent().unwrap()).unwrap();
        fs::write(&corrupt, b"{not json").unwrap();
        assert_eq!(load_settings_from(&corrupt), StoredSettings::default());
        assert_eq!(StoredSettings::default().source, SOURCE_FIXTURE);
    }

    #[test]
    fn old_settings_files_get_video_defaults() {
        // Shape written before video preferences existed.
        let old = r#"{
            "source": "sankaku",
            "query": "rating:s",
            "gelbooru": {"user": "42", "key": "abcdef"},
            "sankaku": {"user": "user@example.invalid", "key": "secret"}
        }"#;
        let settings: StoredSettings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.source, SOURCE_SANKAKU);
        assert_eq!(settings.query, "rating:s");
        assert_eq!(settings.video_volume, 100);
        assert!(!settings.video_muted);
        assert!(!settings.video_loop);
        assert!(!settings.perf_hud);
        // The rest of the document survives too.
        assert_eq!(
            settings.account(SOURCE_SANKAKU).user,
            "user@example.invalid"
        );
        assert_eq!(settings.account(SOURCE_GELBOORU).key, "abcdef");
    }

    #[test]
    fn video_preferences_round_trip() {
        let path = temp_path();
        let mut settings = StoredSettings::default();
        // Stored verbatim: the UI clamps volume, not the config layer.
        settings.video_volume = 0;
        settings.video_muted = true;
        settings.video_loop = true;
        settings.perf_hud = true;
        save_settings_to(&path, &settings).unwrap();
        let loaded = load_settings_from(&path);
        assert_eq!(loaded, settings);
        assert_eq!(loaded.video_volume, 0);
        assert!(loaded.video_muted);
        assert!(loaded.video_loop);
        assert!(loaded.perf_hud);
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_is_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let path = temp_path();
        save_settings_to(&path, &StoredSettings::default()).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
