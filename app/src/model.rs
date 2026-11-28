//! Shared application model: source + paging state, settings, generation
//! guards. Views borrow it briefly; never hold a lock across a frame.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use anyhow::Result;
use leafbooru_core::cache::DiskCache;
use leafbooru_core::config::{
    self, load_settings, save_settings, StoredSettings, SOURCE_FIXTURE, SOURCE_GELBOORU,
    SOURCE_SANKAKU,
};
use leafbooru_core::fixtures::FixtureSource;
use leafbooru_core::models::{MediaLocation, MediaVariant, Page, Post, PostId, SearchQuery};
use leafbooru_core::net_source::{BooruKind, HttpBooru, SourceCredentials};
use leafbooru_core::source::BooruSource;
use leafbooru_core::state::AppState;
use leaf_media::VideoStats;

/// Requested page size; matches the Flutter reference and the Sankaku cap.
pub const PAGE_SIZE: u32 = 20;
/// Anonymous Sankaku browsing stops at 200 posts.
pub const GUEST_POST_CAP: usize = 200;

/// Determinate download progress for one detail media request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    /// Bytes written to the cache so far.
    pub done: u64,
    /// `Content-Length`, or the finished size when the source reported no
    /// total. `None` while the header is absent and bytes are still arriving.
    pub total: Option<u64>,
}

/// Thumbnail throughput for the diagnostics HUD (grid page only).
#[derive(Clone, Copy, Debug, Default)]
pub struct ThumbStats {
    /// Thumbnails that finished since the app started.
    pub completed: u64,
    /// Requests issued but not completed yet (queue plus in flight).
    pub pending: u64,
    /// Bytes written by the completed thumbnails (cache file sizes).
    pub bytes: u64,
    /// Mean request-to-ready latency.
    pub avg_ms: f32,
}

/// Compact byte size for the UI: `512 B`, `1.5 KB`, `3.2 MB`, `1.25 GB`.
/// Mirrors the Flutter `_formatBytes` used by the tile overlay (that copy is
/// module-private in `leaf-widgets`, and core has no formatter).
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceChoice {
    Fixture,
    Gelbooru,
    Sankaku,
}

impl SourceChoice {
    pub fn from_stored(value: &str) -> Self {
        match value {
            SOURCE_GELBOORU => Self::Gelbooru,
            SOURCE_SANKAKU => Self::Sankaku,
            _ => Self::Fixture,
        }
    }

    pub fn stored_id(self) -> &'static str {
        match self {
            Self::Fixture => SOURCE_FIXTURE,
            Self::Gelbooru => "gelbooru",
            Self::Sankaku => "sankaku",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fixture => "Fixture",
            Self::Gelbooru => "Gelbooru",
            Self::Sankaku => "Sankaku",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Fixture => "Synthetic offline posts",
            Self::Gelbooru => "gelbooru.com",
            Self::Sankaku => "chan.sankakucomplex.com",
        }
    }

    pub fn is_http(self) -> bool {
        !matches!(self, Self::Fixture)
    }

    pub fn kind(self) -> Option<BooruKind> {
        match self {
            Self::Gelbooru => Some(BooruKind::Gelbooru),
            Self::Sankaku => Some(BooruKind::Sankaku),
            Self::Fixture => None,
        }
    }
}

struct Inner {
    state: AppState,
    source: Arc<dyn BooruSource>,
    http: Option<Arc<HttpBooru>>,
    choice: SourceChoice,
}

/// Queue/in-flight thumbnail requests, keyed by post id with the moment the
/// request was issued, plus the search generation they belong to.
struct ThumbTrack {
    generation: u64,
    started: HashMap<PostId, Instant>,
}

/// Shared, thread-safe application state. Every view holds an `Arc<AppModel>`.
pub struct AppModel {
    inner: Mutex<Inner>,
    pub settings: Mutex<StoredSettings>,
    pub credentials: Arc<Mutex<SourceCredentials>>,
    pub cache_root: PathBuf,
    /// Latest video playback snapshot for the diagnostics HUD. Written by the
    /// detail view's poll loop (the view owns the player); `None` when no video
    /// session is live.
    ///
    /// TODO(video-perf-hud): wire this from `DetailView` — it owns the player.
    /// In `app/src/detail_view/video.rs::poll_video`, after
    /// `redraw = player.poll(window);` add:
    ///     `self.model.set_video_stats(Some(player.stats()));`
    /// and in `stop_video`, once the player has been taken, add:
    ///     `self.model.set_video_stats(None);`
    video_stats: Mutex<Option<VideoStats>>,
    search_gen: AtomicU64,
    /// Detail media download progress, keyed by post id and written by the
    /// worker thread. Polled by the detail timer; never read under the UI lock.
    detail_progress: Mutex<HashMap<PostId, DownloadProgress>>,
    /// Bumped on progress writes so the detail tick knows to repaint.
    detail_progress_rev: AtomicU64,
    /// Last revision the detail tick consumed.
    detail_progress_seen: AtomicU64,
    /// Queue/in-flight thumbnail requests for the HUD.
    thumb_track: Mutex<ThumbTrack>,
    thumb_completed: AtomicU64,
    thumb_bytes: AtomicU64,
    thumb_micros: AtomicU64,
}

impl AppModel {
    pub fn new() -> Result<Self> {
        let settings = load_settings();
        let choice = SourceChoice::from_stored(&settings.source);
        let credentials = Arc::new(Mutex::new(SourceCredentials::default()));
        // Preload the stored account so the first search and every media
        // request carry credentials. The session itself is re-established by
        // an explicit sign-in (there is no background auto-login yet).
        if let Some(kind) = choice.kind() {
            let account = settings.account(kind.id());
            if !account.is_empty() {
                *credentials.lock().unwrap_or_else(|e| e.into_inner()) = SourceCredentials {
                    user: account.user.clone(),
                    key: account.key.clone(),
                    logged_in: false,
                };
            }
        }
        let (source, http) = build_source(choice, &credentials)?;
        let cache_root = config::media_cache_dir();
        let state = AppState::new(source.clone(), DiskCache::new(&cache_root)?);
        Ok(Self {
            inner: Mutex::new(Inner {
                state,
                source,
                http,
                choice,
            }),
            settings: Mutex::new(settings),
            credentials,
            cache_root,
            video_stats: Mutex::new(None),
            search_gen: AtomicU64::new(1),
            detail_progress: Mutex::new(HashMap::new()),
            detail_progress_rev: AtomicU64::new(0),
            detail_progress_seen: AtomicU64::new(0),
            thumb_track: Mutex::new(ThumbTrack {
                generation: 0,
                started: HashMap::new(),
            }),
            thumb_completed: AtomicU64::new(0),
            thumb_bytes: AtomicU64::new(0),
            thumb_micros: AtomicU64::new(0),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn choice(&self) -> SourceChoice {
        self.inner().choice
    }

    pub fn source_id(&self) -> String {
        self.inner().state.source_id().to_owned()
    }

    /// The current source handle, for workers that run a search off the UI
    /// thread (search and paging).
    pub fn source(&self) -> Arc<dyn BooruSource> {
        Arc::clone(&self.inner().source)
    }

    pub fn is_authenticated(&self) -> bool {
        self.credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .logged_in
    }

    pub fn post_count(&self) -> usize {
        self.inner().state.post_count()
    }

    pub fn query(&self) -> String {
        self.inner().state.query().to_owned()
    }

    /// Persist the last submitted query so a restart restores it.
    pub fn remember_query(&self, query: &str) {
        {
            let mut settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            if settings.query == query {
                return;
            }
            settings.query = query.to_owned();
        }
        self.persist_settings();
    }

    /// True when the current source has stored (non-empty) account fields.
    pub fn has_stored_account(&self) -> bool {
        let Some(kind) = self.choice().kind() else {
            return false;
        };
        let settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        !settings.account(kind.id()).is_empty()
    }

    pub fn posts_snapshot(&self) -> Vec<Post> {
        self.inner().state.posts().to_vec()
    }

    pub fn post_at(&self, index: usize) -> Option<Post> {
        self.inner().state.posts().get(index).cloned()
    }

    /// Generation for the current search. Workers capture it and results are
    /// discarded when it no longer matches.
    pub fn search_gen(&self) -> u64 {
        self.search_gen.load(Ordering::Acquire)
    }

    /// Start a new search generation (clears the visible list).
    pub fn begin_search(&self, query: &str) -> u64 {
        let generation = self.search_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let mut inner = self.inner();
        inner.state.clear();
        inner.state.set_query(query.to_owned());
        generation
    }

    /// Install the first page of a search if it is still current.
    pub fn apply_page(&self, generation: u64, query: String, page: Page) -> bool {
        if generation != self.search_gen() {
            return false;
        }
        self.inner().state.apply_page(query, page);
        true
    }

    /// Append a page if it is still current. Returns the number of new posts.
    pub fn apply_more(&self, generation: u64, page: Page) -> Option<usize> {
        if generation != self.search_gen() {
            return None;
        }
        let before = self.post_count();
        self.inner().state.apply_more(page);
        Some(self.post_count().saturating_sub(before))
    }

    pub fn next_page_query(&self) -> Option<SearchQuery> {
        self.inner().state.next_page_query()
    }

    pub fn page_size(&self) -> u32 {
        PAGE_SIZE
    }

    pub fn has_more(&self) -> bool {
        self.inner().state.has_more()
    }

    /// Sankaku stops serving anonymous users after 200 posts.
    pub fn at_guest_limit(&self) -> bool {
        matches!(self.choice(), SourceChoice::Sankaku)
            && !self.is_authenticated()
            && self.post_count() >= GUEST_POST_CAP
    }

    pub fn take_error(&self) -> Option<String> {
        self.inner().state.take_error()
    }

    /// Replace (or clear, with `None`) the video snapshot the perf HUD shows.
    ///
    /// Cheap: it only swaps an `Option`. Call it from the detail view's poll
    /// loop after [`VideoPlayer::stats`](leaf_media::VideoPlayer::stats).
    pub fn set_video_stats(&self, stats: Option<VideoStats>) {
        *self
            .video_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = stats;
    }

    /// Latest video playback snapshot, if a player is live. Cloned so the lock
    /// is never held across a frame.
    pub fn video_stats(&self) -> Option<VideoStats> {
        self.video_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether the HUD has a video snapshot to show, without cloning it.
    pub fn has_video_stats(&self) -> bool {
        self.video_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    // ------------------------------------------------- detail download progress

    /// Worker-safe: record how many bytes of a full-media download have landed.
    /// Only a coarse delta bumps the revision, so a fast link cannot ask the
    /// detail view to repaint more than about once per 64 KiB.
    pub fn note_detail_progress(&self, id: PostId, done: u64, total: Option<u64>) {
        let next = DownloadProgress { done, total };
        let notify = {
            let mut map = self
                .detail_progress
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match map.insert(id, next) {
                None => true,
                Some(prev) => {
                    prev.total != next.total
                        || next.done.saturating_sub(prev.done) >= 64 * 1024
                        || next.total.is_some_and(|total| {
                            next.done >= total && prev.done < total
                        })
                }
            }
        };
        if notify {
            self.detail_progress_rev.fetch_add(1, Ordering::Release);
        }
    }

    /// Latest recorded download progress for `id`, if a download started.
    pub fn detail_progress(&self, id: PostId) -> Option<DownloadProgress> {
        self.detail_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .copied()
    }

    /// Keep progress only for ids the detail view still has a worker in flight
    /// for. Called from the detail render pass, so a finished, failed or
    /// evicted post cannot leave a stalled bar behind.
    pub fn retain_detail_progress(&self, keep: impl Fn(u64) -> bool) {
        self.detail_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| keep(*id));
    }

    /// True once per progress revision. The detail tick calls this to repaint
    /// the loading bar without any blocking work in `render`.
    pub fn take_detail_progress_update(&self) -> bool {
        let revision = self.detail_progress_rev.load(Ordering::Acquire);
        self.detail_progress_seen.swap(revision, Ordering::AcqRel) != revision
    }

    // --------------------------------------------------------- thumbnail stats

    /// Record a queued thumbnail request. A new search generation starts a new
    /// pending set; the cumulative counters keep running.
    pub fn note_thumb_requested(&self, generation: u64, id: PostId) {
        let mut track = self
            .thumb_track
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if track.generation != generation {
            track.generation = generation;
            track.started.clear();
        }
        track.started.entry(id).or_insert_with(Instant::now);
    }

    /// A queued request was discarded before a worker started it (the visible
    /// band moved). It never completes, so drop it from the pending count.
    pub fn note_thumb_cancelled(&self, generation: u64, id: PostId) {
        let mut track = self
            .thumb_track
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if track.generation == generation {
            track.started.remove(&id);
        }
    }

    /// A thumbnail request failed; it leaves the pending set and is not
    /// counted as a completed load.
    pub fn note_thumb_failed(&self, generation: u64, id: PostId) {
        let mut track = self
            .thumb_track
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if track.generation == generation {
            track.started.remove(&id);
        }
    }

    /// A thumbnail is on disk: count the load and its request-to-ready
    /// latency. `bytes` is the cache file size.
    pub fn note_thumb_loaded(&self, generation: u64, id: PostId, bytes: u64) {
        let micros = {
            let mut track = self
                .thumb_track
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if track.generation != generation {
                return;
            }
            track
                .started
                .remove(&id)
                .map(|start| start.elapsed().as_micros() as u64)
                .unwrap_or(0)
        };
        self.thumb_completed.fetch_add(1, Ordering::Relaxed);
        self.thumb_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.thumb_micros.fetch_add(micros, Ordering::Relaxed);
    }

    /// Snapshot for the HUD. `pending` ignores a stale generation so a new
    /// search starts from zero without waiting for the old results.
    pub fn thumb_stats(&self) -> ThumbStats {
        let completed = self.thumb_completed.load(Ordering::Relaxed);
        let bytes = self.thumb_bytes.load(Ordering::Relaxed);
        let micros = self.thumb_micros.load(Ordering::Relaxed);
        let pending = {
            let track = self
                .thumb_track
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if track.generation == self.search_gen() {
                track.started.len() as u64
            } else {
                0
            }
        };
        ThumbStats {
            completed,
            pending,
            bytes,
            avg_ms: if completed > 0 {
                micros as f32 / completed as f32 / 1000.0
            } else {
                0.0
            },
        }
    }

    /// Switch source, rebuild the state, bump the generation and persist the
    /// choice. The caller re-runs the search.
    pub fn switch_source(&self, choice: SourceChoice) -> Result<()> {
        self.search_gen.fetch_add(1, Ordering::AcqRel);
        // Each source has its own stored account; do not carry the previous
        // source's credentials into the new one.
        if let Some(kind) = choice.kind() {
            let account = {
                let settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
                settings.account(kind.id()).clone()
            };
            *self.credentials.lock().unwrap_or_else(|e| e.into_inner()) = SourceCredentials {
                user: account.user,
                key: account.key,
                logged_in: false,
            };
        } else {
            *self.credentials.lock().unwrap_or_else(|e| e.into_inner()) =
                SourceCredentials::default();
        }
        let (source, http) = build_source(choice, &self.credentials)?;
        let mut inner = self.inner();
        inner.state = AppState::new(source.clone(), DiskCache::new(&self.cache_root)?);
        inner.source = source;
        inner.http = http;
        inner.choice = choice;
        drop(inner);
        let mut settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        settings.source = choice.stored_id().to_owned();
        let _ = save_settings(&settings);
        Ok(())
    }

    /// Worker-safe media fetch: clones the source and uses its own small state,
    /// so it never holds the UI lock or mutates the visible list.
    pub fn media_path(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
    ) -> Result<PathBuf, String> {
        self.media_path_with_progress(id, variant, is_video, &mut |_, _| {})
    }

    /// Worker-safe media fetch that reports download progress as
    /// `(downloaded_bytes, total_bytes)`. A disk-cache hit reports the complete
    /// size immediately (see `AppState::media_path_with_progress`).
    pub fn media_path_with_progress(
        &self,
        id: PostId,
        variant: MediaVariant,
        is_video: bool,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, String> {
        let source = Arc::clone(&self.inner().source);
        let cache = DiskCache::new(&self.cache_root).map_err(|e| e.to_string())?;
        let worker = AppState::new(source, cache);
        worker
            .media_path_with_progress(id, variant, is_video, progress)
            .map_err(|e| e.to_string())
    }

    pub fn media_location(&self, id: PostId, variant: MediaVariant) -> Option<MediaLocation> {
        let source = Arc::clone(&self.inner().source);
        source.media_location(id, variant)
    }

    pub fn persist_settings(&self) {
        let settings = self
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let _ = save_settings(&settings);
    }

    /// Apply stored credentials for the current HTTP source (silent restore).
    pub fn restore_credentials(&self) {
        let choice = self.choice();
        let Some(kind) = choice.kind() else {
            return;
        };
        let account = {
            let settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            settings.account(kind.id()).clone()
        };
        if account.is_empty() {
            return;
        }
        *self.credentials.lock().unwrap_or_else(|e| e.into_inner()) = SourceCredentials {
            user: account.user,
            key: account.key,
            logged_in: false,
        };
    }

    /// Blocking sign-in against the current HTTP source. Call from a worker.
    pub fn authenticate(&self) -> Result<(), String> {
        let http = self.inner().http.clone();
        match http {
            Some(http) => http.authenticate().map_err(|e| e.to_string()),
            None => Err("the fixture source has no account".to_owned()),
        }
    }

    /// Forget the session (does not delete stored credentials).
    pub fn deauthenticate(&self) {
        if let Some(http) = self.inner().http.clone() {
            http.deauthenticate();
        }
    }

    /// Save the account fields for the current source and persist them.
    pub fn set_account(&self, source: SourceChoice, user: String, key: String) {
        let Some(kind) = source.kind() else {
            return;
        };
        {
            let mut settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            let account = settings.account_mut(kind.id());
            account.user = user.clone();
            account.key = key.clone();
        }
        *self.credentials.lock().unwrap_or_else(|e| e.into_inner()) =
            SourceCredentials { user, key, logged_in: false };
        self.persist_settings();
    }

    pub fn clear_account(&self, source: SourceChoice) {
        let Some(kind) = source.kind() else {
            return;
        };
        {
            let mut settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
            *settings.account_mut(kind.id()) = crate::model::empty_account();
        }
        *self.credentials.lock().unwrap_or_else(|e| e.into_inner()) = SourceCredentials::default();
        self.persist_settings();
    }
}

pub fn empty_account() -> leafbooru_core::config::StoredAccount {
    leafbooru_core::config::StoredAccount::default()
}

fn build_source(
    choice: SourceChoice,
    credentials: &Arc<Mutex<SourceCredentials>>,
) -> Result<(Arc<dyn BooruSource>, Option<Arc<HttpBooru>>)> {
    match choice.kind() {
        Some(kind) => {
            let http = Arc::new(HttpBooru::new(kind, Arc::clone(credentials))?);
            Ok((http.clone(), Some(http)))
        }
        None => Ok((
            Arc::new(FixtureSource::new(48).discover_video_path()),
            None,
        )),
    }
}
