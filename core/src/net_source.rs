//! HTTP booru sources. Implements the same `BooruSource` trait as the
//! fixture source; no request is made in unit tests. Request/response
//! shapes follow Flutter leafbooru's `gelbooru.dart` and `sankaku.dart`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::models::{
    CoreError, MediaData, MediaKind, MediaLocation, MediaVariant, Page, Post, PostId, Result,
    SearchQuery, Tag, TagKind,
};
use crate::source::BooruSource;

const USER_AGENT: &str = "Leafbooru/0.1";
const GELBOORU_BASE: &str = "https://gelbooru.com";
const GELBOORU_ENDPOINT: &str = "https://gelbooru.com/index.php";
const SANAKU_API: &str = "https://sankakuapi.com";
const SANAKU_WEB: &str = "https://chan.sankakucomplex.com";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BooruKind {
    Gelbooru,
    Sankaku,
}

impl BooruKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Gelbooru => "Gelbooru",
            Self::Sankaku => "Sankaku",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Gelbooru => "gelbooru",
            Self::Sankaku => "sankaku",
        }
    }

    pub fn user_label(self) -> &'static str {
        match self {
            Self::Gelbooru => "User ID",
            Self::Sankaku => "Username",
        }
    }

    pub fn key_label(self) -> &'static str {
        match self {
            Self::Gelbooru => "API Key",
            Self::Sankaku => "Password",
        }
    }

    pub fn initial_page(self) -> u32 {
        match self {
            Self::Gelbooru => 0,
            Self::Sankaku => 1,
        }
    }
}

/// Headers the media host expects, in the order they should be sent.
///
/// `token` is Sankaku's bearer token. It is folded into an `Authorization`
/// header here and must never be logged or included in an error string.
fn media_headers(kind: BooruKind, token: Option<&str>) -> Vec<(String, String)> {
    match kind {
        BooruKind::Sankaku => {
            let mut headers = vec![
                ("api-version".to_owned(), "2".to_owned()),
                (
                    "Referer".to_owned(),
                    "https://www.sankakucomplex.com/".to_owned(),
                ),
            ];
            if let Some(token) = token.filter(|token| !token.is_empty()) {
                headers.push(("Authorization".to_owned(), format!("Bearer {token}")));
            }
            headers
        }
        // The Gelbooru CDN 302s to an HTML page without a same-site Referer;
        // the app then "fetches" HTML and fails to decode it. Flutter sends
        // exactly this header too.
        BooruKind::Gelbooru => vec![(
            "Referer".to_owned(),
            "https://gelbooru.com/".to_owned(),
        )],
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourceCredentials {
    pub user: String,
    pub key: String,
    pub logged_in: bool,
}

impl SourceCredentials {
    /// Parse the credentials Gelbooru shows on its API page — a full URL or a
    /// bare query fragment such as `&api_key=...&user_id=4...`. Parameter order
    /// does not matter; surrounding text/quotes are ignored.
    pub fn from_gelbooru_paste(text: &str) -> Option<Self> {
        let user = query_value(text, "user_id")?;
        let key = query_value(text, "api_key")?;
        Some(Self {
            user,
            key,
            logged_in: false,
        })
    }
}

fn gelbooru_tag_kind(raw: u8) -> TagKind {
    match raw {
        1 => TagKind::Artist,
        3 => TagKind::Copyright,
        4 => TagKind::Character,
        5 => TagKind::Meta,
        _ => TagKind::General,
    }
}

/// Parse a `s=tag&q=index&json=1` response: `{"tag": [ {...} ]}`, a single
/// object, or a bare array. Each entry has `name` and numeric `type`.
fn parse_tag_type_list(value: &Value) -> HashMap<String, u8> {
    let list = value.get("tag").unwrap_or(value);
    let mut found = HashMap::new();
    let mut push = |item: &Value| {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            return;
        };
        let raw = item.get("type").and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        });
        if let Some(raw) = raw {
            found.insert(name.to_owned(), raw.clamp(0, 255) as u8);
        }
    };
    match list {
        Value::Array(items) => {
            for item in items {
                push(item);
            }
        }
        Value::Object(_) => push(list),
        _ => {}
    }
    found
}

fn load_tag_type_cache() -> HashMap<String, u8> {
    std::fs::read(crate::config::tag_type_cache_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Persist the tag-type cache atomically; failures are harmless (the map is
/// still in memory and the next search refetches).
fn save_tag_type_cache(cache: &HashMap<String, u8>) {
    let path = crate::config::tag_type_cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(bytes) = serde_json::to_vec(cache) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn query_value(text: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let end = rest
        .find(|ch: char| {
            matches!(ch, '&' | '#' | '?' | '"' | '\'' | '>' | '<') || ch.is_whitespace()
        })
        .unwrap_or(rest.len());
    let value = rest[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

#[derive(Clone, Debug)]
struct MediaUrl {
    url: String,
    extension: String,
}

#[derive(Clone)]
pub struct HttpBooru {
    kind: BooruKind,
    credentials: Arc<Mutex<SourceCredentials>>,
    token: Arc<Mutex<Option<String>>>,
    media_urls: Arc<Mutex<HashMap<(PostId, MediaVariant), MediaUrl>>>,
    client: reqwest::blocking::Client,
    /// Gelbooru tag name -> raw type id (1 artist, 3 copyright, 4 character,
    /// 5 meta). Persisted in `config::tag_type_cache_path()`.
    tag_types: Arc<Mutex<HashMap<String, u8>>>,
    /// Names the tag index did not return; not retried this session.
    unknown_tag_types: Arc<Mutex<HashSet<String>>>,
}

impl HttpBooru {
    pub fn new(kind: BooruKind, credentials: Arc<Mutex<SourceCredentials>>) -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| CoreError::Source(format!("HTTP client setup failed: {err}")))?;
        let tag_types = match kind {
            BooruKind::Gelbooru => load_tag_type_cache(),
            BooruKind::Sankaku => HashMap::new(),
        };
        Ok(Self {
            kind,
            credentials,
            token: Arc::new(Mutex::new(None)),
            media_urls: Arc::new(Mutex::new(HashMap::new())),
            client,
            tag_types: Arc::new(Mutex::new(tag_types)),
            unknown_tag_types: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    pub fn kind(&self) -> BooruKind {
        self.kind
    }

    pub fn is_authenticated(&self) -> bool {
        self.credentials
            .lock()
            .map(|c| c.logged_in)
            .unwrap_or(false)
    }

    /// Gelbooru credentials are sent with each query, so login is local.
    /// Sankaku exchanges the password for a bearer token.
    pub fn authenticate(&self) -> Result<()> {
        let (user, key) = {
            let credentials = self
                .credentials
                .lock()
                .map_err(|_| CoreError::Source("credentials lock poisoned".to_owned()))?;
            (credentials.user.clone(), credentials.key.clone())
        };
        if user.is_empty() || key.is_empty() {
            return Err(CoreError::Source("user and key are required".to_owned()));
        }
        match self.kind {
            BooruKind::Gelbooru => {
                let mut credentials = self
                    .credentials
                    .lock()
                    .map_err(|_| CoreError::Source("credentials lock poisoned".to_owned()))?;
                credentials.logged_in = true;
                Ok(())
            }
            BooruKind::Sankaku => {
                let response = self
                    .client
                    .post(format!("{SANAKU_API}/auth/token"))
                    .header("api-version", "2")
                    .json(&json!({ "login": user, "password": key }))
                    .send()
                    .map_err(|_| CoreError::Source("login request failed".to_owned()))?;
                if !response.status().is_success() {
                    return Err(CoreError::Source(format!(
                        "login rejected: HTTP {}",
                        response.status().as_u16()
                    )));
                }
                let body: Value = response
                    .json()
                    .map_err(|_| CoreError::Source("login response invalid".to_owned()))?;
                let success = body.get("success").and_then(Value::as_bool).unwrap_or(false);
                let token = body
                    .get("access_token")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if !success || token.is_empty() {
                    return Err(CoreError::Source("login rejected".to_owned()));
                }
                *self
                    .token
                    .lock()
                    .map_err(|_| CoreError::Source("token lock poisoned".to_owned()))? = Some(token);
                let mut credentials = self
                    .credentials
                    .lock()
                    .map_err(|_| CoreError::Source("credentials lock poisoned".to_owned()))?;
                credentials.logged_in = true;
                Ok(())
            }
        }
    }

    pub fn deauthenticate(&self) {
        if let Ok(mut credentials) = self.credentials.lock() {
            credentials.logged_in = false;
        }
        if let Ok(mut token) = self.token.lock() {
            *token = None;
        }
    }

    /// Send a request, retrying transient failures (429/5xx and network errors)
    /// twice with a short backoff. A 408 on this API usually means the guest
    /// browsing limit, which retrying cannot fix, so surface it immediately.
    fn send_retrying(
        &self,
        label: &str,
        build: impl Fn() -> reqwest::blocking::RequestBuilder,
    ) -> Result<reqwest::blocking::Response> {
        const BACKOFF_MS: [u64; 2] = [400, 900];
        let mut attempt = 0usize;
        loop {
            match build().send() {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        return Ok(response);
                    }
                    if let Some(limit) = browsing_limit(&response) {
                        return Err(CoreError::Source(format!(
                            "browsing limit reached ({limit} posts)"
                        )));
                    }
                    if status.as_u16() == 408 {
                        return Err(CoreError::Source(format!(
                            "{label} rejected: HTTP 408 (possible browsing limit)"
                        )));
                    }
                    let retryable = status.as_u16() == 429 || status.is_server_error();
                    if retryable && attempt < BACKOFF_MS.len() {
                        std::thread::sleep(std::time::Duration::from_millis(
                            BACKOFF_MS[attempt],
                        ));
                        attempt += 1;
                        continue;
                    }
                    return Err(CoreError::Source(format!(
                        "{label} rejected: HTTP {}",
                        status.as_u16()
                    )));
                }
                Err(_) if attempt < BACKOFF_MS.len() => {
                    std::thread::sleep(std::time::Duration::from_millis(BACKOFF_MS[attempt]));
                    attempt += 1;
                }
                Err(_) => {
                    return Err(CoreError::Source(format!("{label} request failed")));
                }
            }
        }
    }

    pub fn query_params(&self, query: &SearchQuery) -> Vec<(String, String)> {
        match self.kind {
            BooruKind::Gelbooru => {
                let mut params = vec![
                    ("page".to_owned(), "dapi".to_owned()),
                    ("s".to_owned(), "post".to_owned()),
                    ("q".to_owned(), "index".to_owned()),
                    ("tags".to_owned(), query.tags.clone()),
                    ("limit".to_owned(), query.limit.to_string()),
                    ("pid".to_owned(), query.page.to_string()),
                    ("json".to_owned(), "1".to_owned()),
                ];
                if let Ok(credentials) = self.credentials.lock() {
                    if !credentials.user.is_empty() {
                        params.push(("user_id".to_owned(), credentials.user.clone()));
                    }
                    if !credentials.key.is_empty() {
                        params.push(("api_key".to_owned(), credentials.key.clone()));
                    }
                }
                params
            }
            BooruKind::Sankaku => {
                // Keyset API: `page` is echoed but ignored by the server;
                // without `next` every page returns the same first batch.
                let mut params = vec![
                    ("tags".to_owned(), query.tags.clone()),
                    ("limit".to_owned(), query.limit.to_string()),
                    ("page".to_owned(), query.page.to_string()),
                    ("lang".to_owned(), "en".to_owned()),
                ];
                if let Some(cursor) = query.cursor.as_deref().filter(|c| !c.is_empty()) {
                    params.push(("next".to_owned(), cursor.to_owned()));
                }
                params
            }
        }
    }

    fn remember(&self, post: &Post) {
        if let Ok(mut urls) = self.media_urls.lock() {
            if let Some(url) = post
                .preview_url
                .as_ref()
                .or(post.sample_url.as_ref())
                .or(post.file_url.as_ref())
            {
                urls.insert(
                    (post.id, MediaVariant::Thumbnail),
                    MediaUrl {
                        url: url.clone(),
                        extension: extension_of(url),
                    },
                );
            }
            let full = full_media_url(post);
            if let Some(url) = full {
                urls.insert(
                    (post.id, MediaVariant::Full),
                    MediaUrl {
                        url: url.clone(),
                        extension: extension_of(url),
                    },
                );
            }
        }
    }

    /// Resolve Gelbooru tag types for a freshly parsed page, mirroring the
    /// Flutter client: collect uncached names, fetch the tag index in batches
    /// of 100, cache the result, then apply it (uncached names stay general).
    fn resolve_gelbooru_tag_types(&self, posts: &mut [Post]) {
        let missing = {
            let cache = self.tag_types.lock().unwrap_or_else(|e| e.into_inner());
            let unknown = self
                .unknown_tag_types
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut seen = HashSet::new();
            let mut missing = Vec::new();
            for post in posts.iter() {
                for tag in &post.tags {
                    if !cache.contains_key(&tag.name)
                        && !unknown.contains(&tag.name)
                        && seen.insert(tag.name.clone())
                    {
                        missing.push(tag.name.clone());
                    }
                }
            }
            missing
        };
        for chunk in missing.chunks(100) {
            self.fetch_gelbooru_tag_batch(chunk);
        }
        let cache = self.tag_types.lock().unwrap_or_else(|e| e.into_inner());
        for post in posts.iter_mut() {
            for tag in &mut post.tags {
                if let Some(raw) = cache.get(&tag.name) {
                    tag.kind = gelbooru_tag_kind(*raw);
                }
            }
        }
    }

    fn fetch_gelbooru_tag_batch(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let mut params = vec![
            ("page".to_owned(), "dapi".to_owned()),
            ("s".to_owned(), "tag".to_owned()),
            ("q".to_owned(), "index".to_owned()),
            ("json".to_owned(), "1".to_owned()),
            ("limit".to_owned(), names.len().to_string()),
            ("names".to_owned(), names.join(" ")),
        ];
        if let Ok(credentials) = self.credentials.lock() {
            if !credentials.user.is_empty() {
                params.push(("user_id".to_owned(), credentials.user.clone()));
            }
            if !credentials.key.is_empty() {
                params.push(("api_key".to_owned(), credentials.key.clone()));
            }
        }
        let found = self
            .client
            .get(GELBOORU_ENDPOINT)
            .query(&params)
            .send()
            .and_then(|response| response.json::<Value>())
            .map(|value| parse_tag_type_list(&value))
            .unwrap_or_default();
        let cache = {
            let mut cache = self.tag_types.lock().unwrap_or_else(|e| e.into_inner());
            for (name, raw) in &found {
                cache.insert(name.clone(), *raw);
            }
            cache.clone()
        };
        if !found.is_empty() {
            save_tag_type_cache(&cache);
        }
        let mut unknown = self
            .unknown_tag_types
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for name in names {
            if !found.contains_key(name) {
                unknown.insert(name.clone());
            }
        }
    }

    pub fn parse_gelbooru(value: &Value, page: u32, limit: u32) -> (Vec<Post>, bool) {
        let mut posts = Vec::new();
        if let Some(list) = value.get("post").and_then(Value::as_array) {
            for item in list {
                posts.push(parse_gelbooru_post(item));
            }
        }
        let total = value
            .get("@attributes")
            .and_then(|a| a.get("count"))
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let has_more = total.saturating_sub(page as u64 * limit as u64) > posts.len() as u64
            || posts.len() as u32 >= limit;
        (posts, has_more)
    }

    pub fn parse_sankaku(value: &Value, _page: u32, limit: u32) -> (Vec<Post>, bool) {
        let list = value
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| value.as_array());
        let mut posts = Vec::new();
        if let Some(list) = list {
            for item in list {
                posts.push(parse_sankaku_post(item));
            }
        }
        let has_more = sankaku_next(value).is_some() || posts.len() as u32 >= limit;
        (posts, has_more)
    }
}

fn sankaku_next(value: &Value) -> Option<String> {
    value
        .get("meta")
        .and_then(|m| m.get("next"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn browsing_limit(response: &reqwest::blocking::Response) -> Option<u32> {
    response
        .headers()
        .get("browsing-limit-post")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

fn extension_from_content_type(value: &str) -> &'static str {
    match value.split(';').next().unwrap_or("").trim() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/avif" => "avif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => "bin",
    }
}

/// Read a stream to the end, reporting `(downloaded, total)` after every
/// chunk and once more when the read finishes. `total` is taken from the
/// response headers; preallocation is capped so a bogus `Content-Length`
/// cannot reserve absurd amounts of memory.
fn read_with_progress(
    mut reader: impl std::io::Read,
    total: Option<u64>,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> std::io::Result<Vec<u8>> {
    const CHUNK: usize = 64 * 1024;
    const MAX_PREALLOC: u64 = 16 * 1024 * 1024;

    let capacity = total.map_or(0, |total| total.min(MAX_PREALLOC) as usize);
    let mut bytes = Vec::with_capacity(capacity);
    let mut buffer = [0u8; CHUNK];
    let mut downloaded = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        downloaded += read as u64;
        progress(downloaded, total);
    }
    // The final report is always determinate, even without a Content-Length.
    progress(downloaded, total.or(Some(downloaded)));
    Ok(bytes)
}

fn extension_of(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or("bin");
    let ext = last.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("bin");
    let ext = ext.to_ascii_lowercase();
    if ext.len() <= 5 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        ext
    } else {
        "bin".to_owned()
    }
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn num_field(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                .or_else(|| v.as_i64().and_then(|i| u64::try_from(i).ok()))
        })
        .unwrap_or(0)
}

fn id_text(value: &Value) -> String {
    match value.get("id") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    }
}

fn internal_post_id(source_id: &str) -> u64 {
    if let Ok(numeric) = source_id.parse::<u64>() {
        return numeric;
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in source_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash | (1 << 63)
}

fn is_video_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "webm" | "m4v" | "mov"
    )
}

/// URL for the detail ("full") variant. Animated formats must use the
/// URL used for the detail viewer's Full variant.
///
/// Always the original `file_url` when the source reports one: `sample_url` is
/// a downscaled derivative (Gelbooru's is often ~720-1500 px), so using it made
/// the fullscreen viewer look preview-sized. Animated posts and videos already
/// required the original; static images now match.
fn full_media_url(post: &Post) -> Option<&String> {
    post.file_url.as_ref().or(post.sample_url.as_ref())
}

/// Classify a post from its reported type/extension or, failing that, the
/// file URL's path. Query strings (`clip.mp4?token=…`) must not hide the
/// extension — treating those as images made detail show "image" and fail
/// to decode the MP4 as a picture.
fn is_video_post(
    file_type: Option<&str>,
    extension: Option<&str>,
    file_url: Option<&str>,
) -> bool {
    file_type.is_some_and(|kind| kind.to_ascii_lowercase().starts_with("video/"))
        || extension.is_some_and(is_video_extension)
        || file_url
            .and_then(extension_from_url)
            .as_deref()
            .is_some_and(is_video_extension)
}

/// Optional unsigned integer field: accepts JSON numbers or numeric strings.
fn opt_num_field(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_i64().and_then(|i| u64::try_from(i).ok()))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            .or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f.round() as u64)
            })
    })
}

/// Optional signed integer field: accepts JSON numbers or numeric strings.
fn opt_i64_field(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    })
}

/// Seconds (JSON number or string) → milliseconds, retaining sub-second
/// precision. Rejects non-finite/negative values.
fn opt_seconds_to_ms(value: &Value, key: &str) -> Option<u64> {
    let raw = value.get(key)?;
    let secs = match raw {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some((secs * 1000.0).round() as u64)
}

fn normalize_extension(raw: &str) -> Option<String> {
    let ext = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if ext.is_empty() {
        None
    } else {
        Some(ext)
    }
}

/// Extension from a URL path, or `None` when it has no usable suffix.
fn extension_from_url(url: &str) -> Option<String> {
    let path = url.split('?').next().unwrap_or(url);
    let last = path.rsplit('/').next()?;
    let (_, ext) = last.rsplit_once('.')?;
    normalize_extension(ext)
}

fn opt_id_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn opt_bool_field(value: &Value, key: &str) -> Option<bool> {
    match value.get(key)? {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        Value::Number(number) => number.as_i64().map(|n| n != 0),
        _ => None,
    }
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// Unix seconds → RFC3339 UTC (`2026-01-01T00:00:00Z`). Dependency-free so
/// the core crate needs no date library.
fn unix_seconds_to_rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Sankaku `created_at`: an ISO string, unix seconds, or `{"s": <unix>}`.
fn sankaku_created_at(value: &Value) -> Option<String> {
    match value.get("created_at")? {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Number(_) => opt_i64_field(value, "created_at").map(unix_seconds_to_rfc3339),
        Value::Object(map) => {
            let secs = map.get("s").and_then(|s| {
                s.as_i64()
                    .or_else(|| s.as_u64().and_then(|u| i64::try_from(u).ok()))
                    .or_else(|| s.as_str().and_then(|t| t.trim().parse::<i64>().ok()))
            })?;
            Some(unix_seconds_to_rfc3339(secs))
        }
        _ => None,
    }
}

/// Sakaku `author` is an object; prefer `name`, fall back to `display_name`.
/// Accept a bare string too, defensively.
fn sankaku_uploader(value: &Value) -> Option<String> {
    match value.get("author")? {
        Value::Object(_) => {
            str_field(value.get("author")?, "name")
                .or_else(|| str_field(value.get("author")?, "display_name"))
        }
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// Upstream `source`, ignoring Sankaku's literal `"removed"` marker.
fn upstream_source(value: &Value) -> Option<String> {
    str_field(value, "source").filter(|source| source != "removed")
}

/// Sankaku tag categories: 1 artist, 3 copyright, 4 character, 8 meta.
/// Everything else (including 5) is general, matching Flutter's
/// `_mapTagType` in `lib/booru/sankaku.dart`.
fn sankaku_tag_type(raw: Option<i64>) -> TagKind {
    match raw {
        Some(1) => TagKind::Artist,
        Some(3) => TagKind::Copyright,
        Some(4) => TagKind::Character,
        Some(8) => TagKind::Meta,
        _ => TagKind::General,
    }
}

fn parse_gelbooru_post(value: &Value) -> Post {
    let file_url = str_field(value, "file_url");
    let source_id = id_text(value);
    let id = internal_post_id(&source_id);
    let tags = str_field(value, "tags")
        .unwrap_or_default()
        .split_whitespace()
        .map(|name| Tag {
            name: name.to_owned(),
            kind: TagKind::General,
            count: 0,
        })
        .collect();
    let extension = file_url.as_deref().and_then(extension_from_url);
    let created_at = opt_i64_field(value, "change")
        .map(unix_seconds_to_rfc3339)
        .or_else(|| str_field(value, "created_at"));
    let kind = if is_video_post(None, extension.as_deref(), file_url.as_deref()) {
        MediaKind::Video
    } else {
        MediaKind::Image
    };
    Post {
        id,
        source_id: source_id.clone(),
        width: num_field(value, "width") as u32,
        height: num_field(value, "height") as u32,
        tags,
        kind,
        score: num_field(value, "score") as i32,
        preview_url: str_field(value, "preview_url"),
        sample_url: str_field(value, "sample_url"),
        file_url: file_url.clone(),
        post_url: Some(format!(
            "{GELBOORU_BASE}/index.php?page=post&s=view&id={source_id}"
        )),
        rating: str_field(value, "rating"),
        file_size: opt_num_field(value, "file_size"),
        duration_ms: None,
        created_at,
        uploader: str_field(value, "owner"),
        source_url: upstream_source(value),
        extension,
        parent_id: None,
        has_children: None,
    }
}

fn parse_sankaku_post(value: &Value) -> Post {
    let file_url = str_field(value, "file_url");
    let source_id = id_text(value);
    let id = internal_post_id(&source_id);
    let tags = value
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    let name = str_field(item, "tagName").or_else(|| str_field(item, "name"))?;
                    // Sankaku sends `type` as a JSON number, not a string.
                    let raw = item.get("type").and_then(|value| {
                        value
                            .as_i64()
                            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
                    });
                    let count = num_field(item, "count")
                        .max(num_field(item, "post_count"))
                        .max(num_field(item, "total_post_count")) as u32;
                    Some(Tag {
                        name,
                        kind: sankaku_tag_type(raw),
                        count,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let extension = str_field(value, "file_ext")
        .and_then(|raw| normalize_extension(&raw))
        .or_else(|| file_url.as_deref().and_then(extension_from_url));
    let kind = if is_video_post(
        str_field(value, "file_type").as_deref(),
        extension.as_deref(),
        file_url.as_deref(),
    ) {
        MediaKind::Video
    } else {
        MediaKind::Image
    };
    Post {
        id,
        source_id: source_id.clone(),
        width: num_field(value, "width") as u32,
        height: num_field(value, "height") as u32,
        tags,
        kind,
        score: num_field(value, "total_score") as i32,
        preview_url: str_field(value, "preview_url"),
        sample_url: str_field(value, "sample_url").or_else(|| file_url.clone()),
        file_url: file_url.clone(),
        post_url: Some(format!("{SANAKU_WEB}/post/show/{source_id}")),
        rating: str_field(value, "rating"),
        file_size: opt_num_field(value, "file_size"),
        duration_ms: opt_seconds_to_ms(value, "duration"),
        created_at: sankaku_created_at(value),
        uploader: sankaku_uploader(value),
        source_url: upstream_source(value),
        extension,
        parent_id: opt_id_text(value, "parent_id"),
        has_children: opt_bool_field(value, "has_children"),
    }
}

impl BooruSource for HttpBooru {
    fn id(&self) -> &str {
        self.kind.id()
    }

    fn search(&self, query: &SearchQuery) -> Result<Page> {
        let params = self.query_params(query);
        let response = self.send_retrying("search", || match self.kind {
            BooruKind::Gelbooru => self
                .client
                .get(GELBOORU_ENDPOINT)
                .header("Cookie", "fringeBenefits=yup")
                .query(&params),
            BooruKind::Sankaku => {
                let mut request = self
                    .client
                    .get(format!("{SANAKU_API}/posts/keyset"))
                    .header("api-version", "2")
                    .header("Accept", "application/json, text/plain, */*")
                    .header("Referer", "https://www.sankakucomplex.com/")
                    .header("Origin", "https://www.sankakucomplex.com")
                    .query(&params);
                if let Ok(Some(token)) = self.token.lock().as_deref() {
                    request = request.bearer_auth(token);
                }
                request
            }
        })?;
        let body: Value = response
            .json()
            .map_err(|_| CoreError::Source("search response invalid".to_owned()))?;
        let (mut posts, has_more) = match self.kind {
            BooruKind::Gelbooru => Self::parse_gelbooru(&body, query.page, query.limit),
            BooruKind::Sankaku => Self::parse_sankaku(&body, query.page, query.limit),
        };
        if self.kind == BooruKind::Gelbooru {
            // Gelbooru's post search returns a bare tag string without types.
            // Resolve them from the tag index (cached on disk), like Flutter's
            // `_resolveTagTypes`; failures leave tags general.
            self.resolve_gelbooru_tag_types(&mut posts);
        }
        let next_cursor = match self.kind {
            BooruKind::Gelbooru => None,
            BooruKind::Sankaku => sankaku_next(&body),
        };
        for post in &posts {
            self.remember(post);
        }
        Ok(Page {
            posts,
            page: query.page,
            has_more,
            next_cursor,
        })
    }

    fn media(&self, id: PostId, variant: MediaVariant) -> Result<MediaData> {
        self.media_with_progress(id, variant, &mut |_, _| {})
    }

    /// Directly playable URL for the remembered media entry, with the same
    /// headers `media_with_progress` sends.
    fn media_location(&self, id: PostId, variant: MediaVariant) -> Option<MediaLocation> {
        let url = self
            .media_urls
            .lock()
            .ok()?
            .get(&(id, variant))?
            .url
            .clone();
        let token = self.token.lock().ok().and_then(|token| token.clone());
        Some(MediaLocation {
            url,
            headers: media_headers(self.kind, token.as_deref()),
        })
    }

    fn media_with_progress(
        &self,
        id: PostId,
        variant: MediaVariant,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<MediaData> {
        let entry = self
            .media_urls
            .lock()
            .map_err(|_| CoreError::Source("media url lock poisoned".to_owned()))?
            .get(&(id, variant))
            .cloned()
            .ok_or_else(|| CoreError::Source("no media URL for post".to_owned()))?;
        // Retry only the initial response: once a body read has started a
        // retry would have to discard the partial bytes.
        let response = self.send_retrying("media", || {
            let mut request = self.client.get(&entry.url);
            let token = self.token.lock().ok().and_then(|token| token.clone());
            for (name, value) in media_headers(self.kind, token.as_deref()) {
                request = request.header(name.as_str(), value.as_str());
            }
            request
        })?;
        // Derive the extension before consuming the body.
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let extension = if entry.extension == "bin" {
            extension_from_content_type(content_type).to_owned()
        } else {
            entry.extension
        };
        let total = response.content_length();
        let bytes = read_with_progress(response, total, progress)
            .map_err(|_| CoreError::Source("media body unreadable".to_owned()))?;
        Ok(MediaData { bytes, extension })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::SearchQuery;

    #[test]
    fn parses_synthetic_gelbooru_payload() {
        let value = serde_json::json!({
            "@attributes": {"count": "40"},
            "post": [{
                "id": "11",
                "width": "640",
                "height": "360",
                "score": "7",
                "tags": "alpha beta video",
                "preview_url": "https://example.invalid/thumb.png",
                "sample_url": "https://example.invalid/sample.png",
                "file_url": "https://example.invalid/clip.mp4"
            }]
        });
        let (posts, more) = HttpBooru::parse_gelbooru(&value, 0, 20);
        assert_eq!(posts.len(), 1);
        assert!(more);
        let post = &posts[0];
        assert_eq!(post.id, 11);
        assert!(post.is_video());
        assert_eq!(post.tags.len(), 3);
        assert!(post.tags.iter().all(|t| t.kind == TagKind::General));
        assert_eq!(post.width, 640);
        assert_eq!(post.height, 360);
        assert!(post.post_url.as_ref().is_some_and(|u| u.contains("id=11")));
    }

    #[test]
    fn parses_synthetic_sankaku_payload() {
        let value = serde_json::json!({
            "data": [{
                "id": "22",
                "width": 800,
                "height": 1200,
                "total_score": 9,
                "file_url": "https://example.invalid/still.png",
                "preview_url": "https://example.invalid/preview.png",
                "tags": [
                    {"tagName": "alpha", "type": "1", "count": "12"},
                    {"name": "beta", "type": 4, "post_count": 3},
                    {"name": "gamma", "type": 8},
                    {"name": "delta", "type": 5}
                ]
            }],
            "meta": {"next": "cursor-value"}
        });
        let (posts, more) = HttpBooru::parse_sankaku(&value, 1, 20);
        assert_eq!(posts.len(), 1);
        assert!(more);
        assert_eq!(sankaku_next(&value).as_deref(), Some("cursor-value"));
        let post = &posts[0];
        assert_eq!(post.id, 22);
        assert!(!post.is_video());
        assert_eq!(post.tags[0].kind, TagKind::Artist);
        assert_eq!(post.tags[1].kind, TagKind::Character);
        assert_eq!(post.tags[0].count, 12);
        // Sankaku sends numeric types; 8 is meta and 5 stays general.
        assert_eq!(post.tags[2].kind, TagKind::Meta);
        assert_eq!(post.tags[3].kind, TagKind::General);
    }

    #[test]
    fn sankaku_parses_extended_fields() {
        let value = serde_json::json!({
            "data": [{
                "id": "33",
                "width": 640,
                "height": 480,
                "file_url": "https://example.invalid/still.webp",
                "rating": "q",
                "file_size": "54321",
                "duration": "3.5",
                "created_at": {"s": 1767225600},
                "author": {"name": "author_account", "display_name": "Author Display"},
                "source": "https://example.invalid/upstream",
                "file_ext": "WEBP",
                "parent_id": 42,
                "has_children": true
            }, {
                "id": "34",
                "file_url": "https://example.invalid/clip.mp4",
                "created_at": {"s": "1767225601"},
                "author": {"display_name": "Only Display"},
                "source": "removed",
                "duration": 2,
                "parent_id": "7",
                "has_children": "false"
            }, {
                "id": "35",
                "file_url": "https://example.invalid/iso.png",
                "created_at": "2025-12-31T23:59:59Z"
            }]
        });
        let (posts, _) = HttpBooru::parse_sankaku(&value, 1, 20);
        assert_eq!(posts.len(), 3);

        let first = &posts[0];
        assert_eq!(first.rating.as_deref(), Some("q"));
        assert_eq!(first.file_size, Some(54_321));
        assert_eq!(first.duration_ms, Some(3_500));
        assert_eq!(first.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(first.uploader.as_deref(), Some("author_account"));
        assert_eq!(
            first.source_url.as_deref(),
            Some("https://example.invalid/upstream")
        );
        // file_ext wins and is lowercased.
        assert_eq!(first.extension.as_deref(), Some("webp"));
        assert_eq!(first.parent_id.as_deref(), Some("42"));
        assert_eq!(first.has_children, Some(true));

        let second = &posts[1];
        assert_eq!(second.duration_ms, Some(2_000));
        assert_eq!(second.created_at.as_deref(), Some("2026-01-01T00:00:01Z"));
        // Falls back to display_name when author.name is absent.
        assert_eq!(second.uploader.as_deref(), Some("Only Display"));
        // "removed" means no usable upstream source.
        assert_eq!(second.source_url, None);
        // Extension derived from the file URL when file_ext is missing.
        assert_eq!(second.extension.as_deref(), Some("mp4"));
        assert_eq!(second.parent_id.as_deref(), Some("7"));
        assert_eq!(second.has_children, Some(false));
        assert_eq!(second.rating, None);
        assert_eq!(second.file_size, None);

        // ISO-8601 strings pass through unchanged.
        assert_eq!(
            posts[2].created_at.as_deref(),
            Some("2025-12-31T23:59:59Z")
        );
    }

    #[test]
    fn gelbooru_parses_extended_fields() {
        let value = serde_json::json!({
            "post": [{
                "id": "44",
                "width": "800",
                "height": "600",
                "file_url": "https://example.invalid/pic.PNG?token=1",
                "rating": "s",
                "file_size": 98765,
                "change": 1767225600,
                "owner": "uploader_account",
                "source": "https://example.invalid/source"
            }]
        });
        let (posts, _) = HttpBooru::parse_gelbooru(&value, 0, 20);
        let post = &posts[0];
        assert_eq!(post.rating.as_deref(), Some("s"));
        assert_eq!(post.file_size, Some(98_765));
        assert_eq!(post.created_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(post.uploader.as_deref(), Some("uploader_account"));
        assert_eq!(
            post.source_url.as_deref(),
            Some("https://example.invalid/source")
        );
        // Lowercased extension from the URL, query string ignored.
        assert_eq!(post.extension.as_deref(), Some("png"));
        assert_eq!(post.duration_ms, None);
        assert_eq!(post.parent_id, None);
        assert_eq!(post.has_children, None);
    }

    #[test]
    fn unix_seconds_normalize_to_rfc3339_utc() {
        assert_eq!(unix_seconds_to_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            unix_seconds_to_rfc3339(1_767_225_600),
            "2026-01-01T00:00:00Z"
        );
        assert_eq!(
            unix_seconds_to_rfc3339(1_767_225_599),
            "2025-12-31T23:59:59Z"
        );
    }

    #[test]
    fn media_headers_match_the_fetch_requests() {
        let sankaku = media_headers(BooruKind::Sankaku, None);
        assert_eq!(
            sankaku,
            vec![
                ("api-version".to_owned(), "2".to_owned()),
                (
                    "Referer".to_owned(),
                    "https://www.sankakucomplex.com/".to_owned()
                ),
            ]
        );
        let with_token = media_headers(BooruKind::Sankaku, Some("secret-token"));
        assert_eq!(with_token.len(), 3);
        assert_eq!(
            with_token.last(),
            Some(&(
                "Authorization".to_owned(),
                "Bearer secret-token".to_owned()
            ))
        );
        // An empty token must not produce an Authorization header.
        assert_eq!(media_headers(BooruKind::Sankaku, Some("")), sankaku);
        // Gelbooru needs only the same-site Referer.
        assert_eq!(
            media_headers(BooruKind::Gelbooru, Some("secret-token")),
            vec![("Referer".to_owned(), "https://gelbooru.com/".to_owned())]
        );
    }

    #[test]
    fn media_location_reads_the_remembered_url() {
        let credentials = Arc::new(Mutex::new(SourceCredentials::default()));
        let sankaku = HttpBooru::new(BooruKind::Sankaku, credentials).unwrap();
        let post = parse_sankaku_post(&serde_json::json!({
            "id": "77",
            "file_url": "https://example.invalid/clip.mp4"
        }));
        sankaku.remember(&post);

        let location = sankaku
            .media_location(post.id, MediaVariant::Full)
            .expect("remembered full URL");
        assert_eq!(location.url, "https://example.invalid/clip.mp4");
        assert!(location
            .headers
            .iter()
            .any(|(name, value)| name == "api-version" && value == "2"));
        // No token yet: no Authorization header and no leaked secret.
        assert!(!location
            .headers
            .iter()
            .any(|(name, _)| name == "Authorization"));

        *sankaku.token.lock().unwrap() = Some("secret-token".to_owned());
        let location = sankaku
            .media_location(post.id, MediaVariant::Full)
            .unwrap();
        assert!(location.headers.iter().any(|(name, value)| {
            name == "Authorization" && value == "Bearer secret-token"
        }));

        assert!(sankaku
            .media_location(post.id.wrapping_add(1), MediaVariant::Full)
            .is_none());
    }

    #[test]
    fn request_params_follow_the_flutter_clients() {
        let credentials = Arc::new(Mutex::new(SourceCredentials {
            user: "user".to_owned(),
            key: "key".to_owned(),
            logged_in: false,
        }));
        let gelbooru = HttpBooru::new(BooruKind::Gelbooru, Arc::clone(&credentials)).unwrap();
        let params = gelbooru.query_params(&SearchQuery::new("alpha"));
        assert!(params.iter().any(|(k, v)| k == "page" && v == "dapi"));
        assert!(params.iter().any(|(k, v)| k == "s" && v == "post"));
        assert!(params.iter().any(|(k, v)| k == "pid" && v == "0"));
        assert!(params.iter().any(|(k, v)| k == "tags" && v == "alpha"));
        assert!(params.iter().any(|(k, _)| k == "api_key"));
        assert!(params.iter().any(|(k, _)| k == "user_id"));
        let sankaku = HttpBooru::new(BooruKind::Sankaku, credentials).unwrap();
        let params = sankaku.query_params(&SearchQuery::new("alpha").with_page(1));
        assert!(params.iter().any(|(k, v)| k == "page" && v == "1"));
        assert!(params.iter().any(|(k, v)| k == "lang" && v == "en"));
        assert!(!params.iter().any(|(k, _)| k == "next"));
        assert!(!params.iter().any(|(k, _)| k == "api_key"));
        let params = sankaku.query_params(
            &SearchQuery::new("alpha")
                .with_page(2)
                .with_cursor(Some("cursor-value".to_owned())),
        );
        assert!(params.iter().any(|(k, v)| k == "next" && v == "cursor-value"));
        assert_eq!(BooruKind::Gelbooru.initial_page(), 0);
        assert_eq!(BooruKind::Sankaku.initial_page(), 1);
        assert_eq!(SearchQuery::new("x").limit, 20);
    }

    #[test]
    fn opaque_and_numeric_post_ids_are_distinct() {
        let opaque = parse_sankaku_post(&serde_json::json!({
            "id": "Jbag3Lqq6aQ",
            "width": 640,
            "height": 360
        }));
        let numeric = parse_gelbooru_post(&serde_json::json!({
            "id": "12345",
            "width": 640,
            "height": 360
        }));
        let numeric_number = parse_sankaku_post(&serde_json::json!({
            "id": 12345,
            "width": 640,
            "height": 360
        }));
        assert_eq!(opaque.source_id, "Jbag3Lqq6aQ");
        assert_eq!(numeric.source_id, "12345");
        assert_eq!(numeric.id, 12345);
        assert_eq!(numeric_number.id, 12345);
        assert_ne!(opaque.id, numeric.id);
        assert_ne!(opaque.id, numeric_number.id);
        assert_ne!(opaque.source_id, numeric.source_id);
    }

    #[test]
    fn parses_gelbooru_credentials_paste() {
        let from_url = SourceCredentials::from_gelbooru_paste(
            "https://gelbooru.com/index.php?page=account&s=options&api_key=abc123&user_id=42",
        )
        .unwrap();
        assert_eq!(from_url.user, "42");
        assert_eq!(from_url.key, "abc123");
        assert!(!from_url.logged_in);

        let from_fragment = SourceCredentials::from_gelbooru_paste(
            "&user_id=7&api_key=deadbeef ",
        )
        .unwrap();
        assert_eq!(from_fragment.user, "7");
        assert_eq!(from_fragment.key, "deadbeef");

        assert!(SourceCredentials::from_gelbooru_paste("api_key=only").is_none());
        assert!(SourceCredentials::from_gelbooru_paste("").is_none());
    }

    #[test]
    fn video_posts_survive_query_strings() {
        let with_type = parse_sankaku_post(&serde_json::json!({
            "id": "v1",
            "width": 1280,
            "height": 720,
            "file_url": "https://example.invalid/clip.mp4?token=abc",
            "file_ext": "mp4",
            "file_type": "video/mp4"
        }));
        assert!(with_type.is_video());
        assert_eq!(with_type.extension.as_deref(), Some("mp4"));

        let ext_from_url = parse_sankaku_post(&serde_json::json!({
            "id": "v2",
            "file_url": "https://example.invalid/v.webm?x=1"
        }));
        assert!(ext_from_url.is_video());

        let gelbooru = parse_gelbooru_post(&serde_json::json!({
            "id": "5",
            "width": 640,
            "height": 360,
            "file_url": "https://example.invalid/a.mp4?x=1"
        }));
        assert!(gelbooru.is_video());
        assert_eq!(gelbooru.extension.as_deref(), Some("mp4"));

        let still = parse_gelbooru_post(&serde_json::json!({
            "id": "6",
            "file_url": "https://example.invalid/pic.png?x=1"
        }));
        assert!(!still.is_video());
    }

    #[test]
    fn animated_posts_use_the_original_file_for_full() {
        let gif = parse_sankaku_post(&serde_json::json!({
            "id": "g1",
            "file_url": "https://example.invalid/animated.gif",
            "sample_url": "https://example.invalid/sample.jpg",
            "file_ext": "gif"
        }));
        assert_eq!(
            full_media_url(&gif).map(String::as_str),
            Some("https://example.invalid/animated.gif")
        );

        let still = parse_sankaku_post(&serde_json::json!({
            "id": "s1",
            "file_url": "https://example.invalid/original.png",
            "sample_url": "https://example.invalid/sample.jpg",
            "file_ext": "png"
        }));
        assert_eq!(
            full_media_url(&still).map(String::as_str),
            Some("https://example.invalid/original.png")
        );

        let video = parse_sankaku_post(&serde_json::json!({
            "id": "v1",
            "file_url": "https://example.invalid/clip.mp4",
            "sample_url": "https://example.invalid/poster.jpg",
            "file_ext": "mp4"
        }));
        assert_eq!(
            full_media_url(&video).map(String::as_str),
            Some("https://example.invalid/clip.mp4")
        );
    }

    #[test]
    fn extension_falls_back_for_unknown_urls() {
        assert_eq!(extension_of("https://example.invalid/a.PNG?x=1"), "png");
        assert_eq!(extension_of("https://example.invalid/noext"), "bin");
    }

    #[test]
    fn read_with_progress_reports_monotonic_bytes() {
        let data: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let total = data.len() as u64;
        let mut reports = Vec::new();
        let bytes = read_with_progress(
            std::io::Cursor::new(data.clone()),
            Some(total),
            &mut |downloaded, total| reports.push((downloaded, total)),
        )
        .unwrap();
        assert_eq!(bytes, data);
        assert!(!reports.is_empty());
        let mut previous = 0;
        for (downloaded, reported_total) in &reports {
            assert_eq!(*reported_total, Some(total));
            assert!(*downloaded >= previous);
            assert!(*downloaded <= total);
            previous = *downloaded;
        }
        assert_eq!(reports.last(), Some(&(total, Some(total))));
    }

    #[test]
    fn read_with_progress_handles_unknown_total() {
        let data = vec![7u8; 100_000];
        let total = data.len() as u64;
        let mut reports = Vec::new();
        let bytes = read_with_progress(
            std::io::Cursor::new(data.clone()),
            None,
            &mut |downloaded, total| reports.push((downloaded, total)),
        )
        .unwrap();
        assert_eq!(bytes, data);
        assert!(reports.len() >= 2);
        // While streaming there is no total; the final report is determinate.
        assert!(reports[..reports.len() - 1]
            .iter()
            .all(|(_, total)| total.is_none()));
        assert!(reports[..reports.len() - 1]
            .iter()
            .all(|(downloaded, _)| *downloaded > 0));
        assert_eq!(reports.last(), Some(&(total, Some(total))));
    }

    #[test]
    fn read_with_progress_reports_empty_stream() {
        let mut reports = Vec::new();
        let bytes = read_with_progress(
            std::io::Cursor::new(Vec::<u8>::new()),
            None,
            &mut |downloaded, total| reports.push((downloaded, total)),
        )
        .unwrap();
        assert!(bytes.is_empty());
        assert_eq!(reports, vec![(0, Some(0))]);
    }

    #[test]
    fn gelbooru_tag_type_index_parses_and_maps() {
        let value = serde_json::json!({
            "tag": [
                {"name": "artist_name", "type": "1"},
                {"name": "copyright_name", "type": 3},
                {"name": "character_name", "type": "4"},
                {"name": "meta_name", "type": 5},
                {"name": "general_name", "type": 0},
                {"name": "no_type"}
            ]
        });
        let found = parse_tag_type_list(&value);
        assert_eq!(found.len(), 5);
        assert_eq!(gelbooru_tag_kind(found["artist_name"]), TagKind::Artist);
        assert_eq!(gelbooru_tag_kind(found["copyright_name"]), TagKind::Copyright);
        assert_eq!(gelbooru_tag_kind(found["character_name"]), TagKind::Character);
        assert_eq!(gelbooru_tag_kind(found["meta_name"]), TagKind::Meta);
        assert_eq!(gelbooru_tag_kind(found["general_name"]), TagKind::General);
        // A single-object response is accepted too.
        let single = parse_tag_type_list(&serde_json::json!({"name": "x", "type": 1}));
        assert_eq!(single.get("x"), Some(&1));
    }
}
