//! HTTP booru sources. Implements the same `BooruSource` trait as the
//! fixture source; no request is made in unit tests. Request/response
//! shapes follow Flutter leafbooru's `gelbooru.dart` and `sankaku.dart`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::models::{
    CoreError, MediaData, MediaKind, MediaVariant, Page, Post, PostId, Result, SearchQuery, Tag,
    TagKind,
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

#[derive(Clone, Debug, Default)]
pub struct SourceCredentials {
    pub user: String,
    pub key: String,
    pub logged_in: bool,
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
    limit: u32,
}

impl HttpBooru {
    pub fn new(kind: BooruKind, credentials: Arc<Mutex<SourceCredentials>>) -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| CoreError::Source(format!("HTTP client setup failed: {err}")))?;
        Ok(Self {
            kind,
            credentials,
            token: Arc::new(Mutex::new(None)),
            media_urls: Arc::new(Mutex::new(HashMap::new())),
            client,
            limit: 20,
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

    pub fn query_params(&self, query: &str, page: u32) -> Vec<(String, String)> {
        match self.kind {
            BooruKind::Gelbooru => {
                let mut params = vec![
                    ("page".to_owned(), "dapi".to_owned()),
                    ("s".to_owned(), "post".to_owned()),
                    ("q".to_owned(), "index".to_owned()),
                    ("tags".to_owned(), query.to_owned()),
                    ("limit".to_owned(), self.limit.to_string()),
                    ("pid".to_owned(), page.to_string()),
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
                let params = vec![
                    ("tags".to_owned(), query.to_owned()),
                    ("limit".to_owned(), self.limit.to_string()),
                    ("page".to_owned(), page.to_string()),
                    ("lang".to_owned(), "en".to_owned()),
                ];
                params
            }
        }
    }

    fn remember(&self, post: &Post) {
        if let Ok(mut urls) = self.media_urls.lock() {
            if let Some(url) = &post.preview_url {
                urls.insert(
                    (post.id, MediaVariant::Thumbnail),
                    MediaUrl {
                        url: url.clone(),
                        extension: extension_of(url),
                    },
                );
            }
            if let Some(url) = post.sample_url.as_ref().or(post.file_url.as_ref()) {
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
        let next = value
            .get("meta")
            .and_then(|m| m.get("next"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let has_more = next.is_some() || posts.len() as u32 >= limit;
        (posts, has_more)
    }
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

fn is_video_url(url: &Option<String>) -> bool {
    url.as_deref()
        .is_some_and(|u| u.ends_with(".mp4") || u.ends_with(".webm"))
}

fn gelbooru_tag_type(raw: &str) -> TagKind {
    match raw {
        "1" => TagKind::Artist,
        "3" => TagKind::Copyright,
        "4" => TagKind::Character,
        "5" => TagKind::Meta,
        _ => TagKind::General,
    }
}

fn parse_gelbooru_post(value: &Value) -> Post {
    let file_url = str_field(value, "file_url");
    let id = num_field(value, "id");
    let tags = str_field(value, "tags")
        .unwrap_or_default()
        .split_whitespace()
        .map(|name| Tag {
            name: name.to_owned(),
            kind: TagKind::General,
            count: 0,
        })
        .collect();
    Post {
        id,
        width: num_field(value, "width") as u32,
        height: num_field(value, "height") as u32,
        tags,
        kind: if is_video_url(&file_url) {
            MediaKind::Video
        } else {
            MediaKind::Image
        },
        score: num_field(value, "score") as i32,
        preview_url: str_field(value, "preview_url"),
        sample_url: str_field(value, "sample_url"),
        file_url: file_url.clone(),
        post_url: Some(format!("{GELBOORU_BASE}/index.php?page=post&s=view&id={id}")),
    }
}

fn parse_sankaku_post(value: &Value) -> Post {
    let file_url = str_field(value, "file_url");
    let id = num_field(value, "id");
    let tags = value
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    let name = str_field(item, "tagName").or_else(|| str_field(item, "name"))?;
                    let raw = item
                        .get("type")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("type").and_then(Value::as_i64).map(|_| "0"))
                        .unwrap_or("0");
                    let count = num_field(item, "count")
                        .max(num_field(item, "post_count"))
                        .max(num_field(item, "total_post_count")) as u32;
                    Some(Tag {
                        name,
                        kind: gelbooru_tag_type(raw),
                        count,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Post {
        id,
        width: num_field(value, "width") as u32,
        height: num_field(value, "height") as u32,
        tags,
        kind: if is_video_url(&file_url) {
            MediaKind::Video
        } else {
            MediaKind::Image
        },
        score: num_field(value, "total_score") as i32,
        preview_url: str_field(value, "preview_url"),
        sample_url: str_field(value, "sample_url").or_else(|| file_url.clone()),
        file_url: file_url.clone(),
        post_url: Some(format!("{SANAKU_WEB}/post/show/{id}")),
    }
}

impl BooruSource for HttpBooru {
    fn id(&self) -> &str {
        self.kind.id()
    }

    fn search(&self, query: &SearchQuery) -> Result<Page> {
        let params = self.query_params(&query.tags, query.page);
        let request = match self.kind {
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
        };
        let response = request
            .send()
            .map_err(|_| CoreError::Source("search request failed".to_owned()))?;
        if !response.status().is_success() {
            return Err(CoreError::Source(format!(
                "search rejected: HTTP {}",
                response.status().as_u16()
            )));
        }
        let body: Value = response
            .json()
            .map_err(|_| CoreError::Source("search response invalid".to_owned()))?;
        let (posts, has_more) = match self.kind {
            BooruKind::Gelbooru => Self::parse_gelbooru(&body, query.page, query.limit),
            BooruKind::Sankaku => Self::parse_sankaku(&body, query.page, query.limit),
        };
        for post in &posts {
            self.remember(post);
        }
        Ok(Page {
            posts,
            page: query.page,
            has_more,
        })
    }

    fn media(&self, id: PostId, variant: MediaVariant) -> Result<MediaData> {
        let entry = self
            .media_urls
            .lock()
            .map_err(|_| CoreError::Source("media url lock poisoned".to_owned()))?
            .get(&(id, variant))
            .cloned()
            .ok_or_else(|| CoreError::Source("no media URL for post".to_owned()))?;
        let mut request = self.client.get(&entry.url);
        if self.kind == BooruKind::Sankaku {
            request = request
                .header("api-version", "2")
                .header("Referer", "https://www.sankakucomplex.com/");
            if let Ok(Some(token)) = self.token.lock().as_deref() {
                request = request.bearer_auth(token);
            }
        }
        let response = request
            .send()
            .map_err(|_| CoreError::Source("media request failed".to_owned()))?;
        if !response.status().is_success() {
            return Err(CoreError::Source(format!(
                "media rejected: HTTP {}",
                response.status().as_u16()
            )));
        }
        let bytes = response
            .bytes()
            .map_err(|_| CoreError::Source("media body unreadable".to_owned()))?;
        Ok(MediaData {
            bytes: bytes.to_vec(),
            extension: entry.extension,
        })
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
                    {"name": "beta", "type": "4", "post_count": 3}
                ]
            }],
            "meta": {"next": "cursor-value"}
        });
        let (posts, more) = HttpBooru::parse_sankaku(&value, 1, 20);
        assert_eq!(posts.len(), 1);
        assert!(more);
        let post = &posts[0];
        assert_eq!(post.id, 22);
        assert!(!post.is_video());
        assert_eq!(post.tags[0].kind, TagKind::Artist);
        assert_eq!(post.tags[1].kind, TagKind::Character);
        assert_eq!(post.tags[0].count, 12);
    }

    #[test]
    fn request_params_follow_the_flutter_clients() {
        let credentials = Arc::new(Mutex::new(SourceCredentials {
            user: "user".to_owned(),
            key: "key".to_owned(),
            logged_in: false,
        }));
        let gelbooru = HttpBooru::new(BooruKind::Gelbooru, Arc::clone(&credentials)).unwrap();
        let params = gelbooru.query_params("alpha", 0);
        assert!(params.iter().any(|(k, v)| k == "page" && v == "dapi"));
        assert!(params.iter().any(|(k, v)| k == "s" && v == "post"));
        assert!(params.iter().any(|(k, v)| k == "pid" && v == "0"));
        assert!(params.iter().any(|(k, v)| k == "tags" && v == "alpha"));
        assert!(params.iter().any(|(k, _)| k == "api_key"));
        assert!(params.iter().any(|(k, _)| k == "user_id"));
        let sankaku = HttpBooru::new(BooruKind::Sankaku, credentials).unwrap();
        let params = sankaku.query_params("alpha", 1);
        assert!(params.iter().any(|(k, v)| k == "page" && v == "1"));
        assert!(params.iter().any(|(k, v)| k == "lang" && v == "en"));
        assert!(!params.iter().any(|(k, _)| k == "api_key"));
        assert_eq!(BooruKind::Gelbooru.initial_page(), 0);
        assert_eq!(BooruKind::Sankaku.initial_page(), 1);
        assert_eq!(SearchQuery::new("x").limit, 24);
    }

    #[test]
    fn extension_falls_back_for_unknown_urls() {
        assert_eq!(extension_of("https://example.invalid/a.PNG?x=1"), "png");
        assert_eq!(extension_of("https://example.invalid/noext"), "bin");
    }
}
