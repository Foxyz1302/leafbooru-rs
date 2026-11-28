//! Shared application model: source + paging state, settings, generation
//! guards. Views borrow it briefly; never hold a lock across a frame.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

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
        let source = Arc::clone(&self.inner().source);
        let cache = DiskCache::new(&self.cache_root).map_err(|e| e.to_string())?;
        let worker = AppState::new(source, cache);
        worker
            .media_path(id, variant, is_video)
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
