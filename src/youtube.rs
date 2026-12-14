//! YouTube Music via InnerTube (pure Rust, zero API keys required).
//!
//! * **Catalog & Search:** talks to `music.youtube.com/youtubei/v1/*` as
//!   `WEB_REMIX` (with `WEB` fallback for channel uploads), fetching Explore /
//!   Trending / Charts, Search (songs, albums, artists, playlists), full
//!   paginated playlists, albums, artist discographies, and `RDAMVM` radio.
//! * **Direct Audio Playback:** resolves direct AAC/M4A audio streams (`itag
//!   140` / `139`) using a multi-profile pipeline (`ANDROID_VR` /
//!   `VISIONOS`, plus `TVHTML5` when signed in), probes reachability, downloads
//!   in parallel 1 MB chunks, caches locally, and plays straight through
//!   Starlite's native `rodio` engine (full EQ, DSP effects, gapless/crossfade,
//!   lyrics, and CD shelf previews).
//! * **Optional YouTube Account Sign-In:** TV Device Code OAuth flow (just like
//!   device flow) so users can sign in with a short code at `google.com/device` to
//!   load their YouTube playlists and Liked Music — no Google Cloud setup.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::library::{data_dir, downloads_dir, Track};
use crate::ytmusic::{
    self, clean_artist, extract_continuation_token, get_artist_top_songs_browse, get_queue_items,
    is_junk_video, make_youtube_track, map_album_details, map_artist_details, map_browse_tracks,
    map_channel_uploads, map_explore_shelves, map_playlist_details, map_radio_track,
    map_search_response, matches_query_well, parse_account_name, parse_tv_tiles, SearchFilter,
    SearchItem, VIDEO_SEARCH_PARAMS,
};

const VISITOR_TTL: Duration = Duration::from_secs(5 * 3600 + 30 * 60);
const VISITOR_COOLDOWN: Duration = Duration::from_secs(60);
const PROBE_OFFSET: u64 = 1_048_576 + 4096;
const CHUNK_SIZE: u64 = 1024 * 1024;
const CHUNK_WORKERS: usize = 4;
const MAX_CACHE_BYTES: u64 = 250 * 1024 * 1024; // 250 MB audio cache
const MAX_CONTINUATION_PAGES: usize = 50;

const TV_PAGE_URL: &str = "https://www.youtube.com/tv";
const DEVICE_CODE_URL: &str = "https://www.youtube.com/o/oauth2/device/code";
const TV_TOKEN_URL: &str = "https://www.youtube.com/o/oauth2/token";
const TV_SCOPE: &str = "http://gdata.youtube.com https://www.googleapis.com/auth/youtube-paid-content";
const DEVICE_GRANT: &str = "http://oauth.net/grant_type/device/1.0";

/// A YouTube / Navidrome / Jellyfin playlist shown on Explore or Server pages.
#[derive(Clone, Debug)]
pub struct RemotePlaylist {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artwork: Option<String>,
    pub permalink: Option<String>,
    pub track_count: u64,
}

/// An album card returned by YouTube Music Explore, Search, or Artist pages.
#[derive(Clone, Debug)]
pub struct YtAlbumCard {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub artwork: Option<String>,
}

/// An artist card returned by YouTube Music Search.
#[derive(Clone, Debug)]
pub struct YtArtistCard {
    pub id: String,
    pub name: String,
    pub artwork: Option<String>,
    pub subtitle: String,
}

/// Explore page payload (all loaded without any API key).
#[derive(Clone, Debug, Default)]
pub struct YtExploreData {
    pub trending: Vec<Track>,
    pub albums: Vec<YtAlbumCard>,
    pub playlists: Vec<RemotePlaylist>,
    pub account_playlists: Vec<RemotePlaylist>,
}

/// Search page payload.
#[derive(Clone, Debug, Default)]
pub struct YtSearchResults {
    pub query: String,
    pub top_result: Option<SearchItem>,
    /// Best matching YouTube music video ID for the Top Result video preview stage.
    pub preview_video_id: Option<String>,
    pub tracks: Vec<Track>,
    pub albums: Vec<YtAlbumCard>,
    pub artists: Vec<YtArtistCard>,
    pub playlists: Vec<RemotePlaylist>,
}

/// Full YouTube Music artist page details.
#[derive(Clone, Debug)]
pub struct YtArtistDetails {
    pub id: String,
    pub name: String,
    pub artwork: Option<String>,
    pub monthly_listeners: Option<String>,
    pub tracks: Vec<Track>,
    pub albums: Vec<YtAlbumCard>,
    pub singles: Vec<YtAlbumCard>,
}

/// Device-code prompt shown during YouTube TV sign-in.
#[derive(Clone, Debug)]
pub struct TvDeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub activation_url: String,
    pub expires_at: u64,
    pub interval_secs: u64,
}

/// Minimal xorshift so each refresh / shuffle produces a fresh order.
pub struct Rng(pub u64);
impl Rng {
    pub fn seeded() -> Rng {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Rng(t.as_nanos() as u64 | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn random_uuid() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

// ── InnerTube Client Profiles ───────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Profile {
    WebRemix,
    Web,
    AndroidVr,
    VisionOs,
    TvAccount,
}

impl Profile {
    fn client_name(self) -> &'static str {
        match self {
            Profile::WebRemix => "WEB_REMIX",
            Profile::Web => "WEB",
            Profile::AndroidVr => "ANDROID_VR",
            Profile::VisionOs => "VISIONOS",
            Profile::TvAccount => "TVHTML5",
        }
    }

    fn client_version(self) -> &'static str {
        match self {
            Profile::WebRemix => "1.20260911.08.00",
            Profile::Web => "2.20260910.00.00",
            Profile::AndroidVr => "1.65.10",
            Profile::VisionOs => "1.02",
            Profile::TvAccount => "7.20260707.07.00",
        }
    }

    fn client_id_header(self) -> &'static str {
        match self {
            Profile::WebRemix => "67",
            Profile::Web => "1",
            Profile::AndroidVr => "28",
            Profile::VisionOs => "101",
            Profile::TvAccount => "7",
        }
    }

    fn origin(self) -> &'static str {
        match self {
            Profile::WebRemix => "https://music.youtube.com",
            _ => "https://www.youtube.com",
        }
    }

    fn user_agent(self) -> &'static str {
        match self {
            Profile::WebRemix | Profile::Web => {
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            }
            Profile::AndroidVr => {
                "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
            }
            Profile::VisionOs => {
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"
            }
            Profile::TvAccount => {
                "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)"
            }
        }
    }

    fn client_context(self, gl: &str, visitor: &str) -> Value {
        let mut c = serde_json::Map::new();
        c.insert("clientName".into(), json!(self.client_name()));
        c.insert("clientVersion".into(), json!(self.client_version()));
        c.insert("hl".into(), json!("en"));
        c.insert("gl".into(), json!(gl));
        if !visitor.is_empty() {
            c.insert("visitorData".into(), json!(visitor));
        }
        match self {
            Profile::AndroidVr => {
                c.insert("userAgent".into(), json!(self.user_agent()));
                c.insert("osName".into(), json!("Android"));
                c.insert("osVersion".into(), json!("12L"));
                c.insert("deviceMake".into(), json!("Oculus"));
                c.insert("deviceModel".into(), json!("Quest 3"));
                c.insert("androidSdkVersion".into(), json!(32));
            }
            Profile::VisionOs => {
                c.insert("userAgent".into(), json!(self.user_agent()));
                c.insert("osName".into(), json!("visionOS"));
                c.insert("osVersion".into(), json!("26.5.23O471"));
                c.insert("deviceMake".into(), json!("Apple"));
                c.insert("deviceModel".into(), json!("RealityDevice17,1"));
            }
            Profile::TvAccount => {
                c.insert("userAgent".into(), json!(self.user_agent()));
            }
            _ => {}
        }
        Value::Object(c)
    }
}

const PLAYBACK_PROFILES: [Profile; 2] = [Profile::AndroidVr, Profile::VisionOs];

// ── Saved State & TV OAuth Credentials ─────────────────────────────

#[derive(Clone, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    off: bool,
    // TV OAuth tokens (optional, for personal YouTube playlists & Liked Music).
    tv_access: Option<String>,
    tv_refresh: Option<String>,
    tv_expires_at: u64,
    tv_client_id: Option<String>,
    tv_client_secret: Option<String>,
    account: Option<String>,
    #[serde(default)]
    download: crate::convert::DownloadPrefs,
}

#[derive(Clone)]
struct TvClient {
    id: String,
    secret: String,
}

struct VisitorCache {
    value: Option<String>,
    expires_at: Option<Instant>,
    failed_at: Option<Instant>,
}

pub struct ResolvedAudio {
    pub url: String,
    pub content_length: Option<u64>,
    pub user_agent: &'static str,
}

pub struct YouTube {
    agent: ureq::Agent,
    saved: Mutex<Saved>,
    visitor: Mutex<VisitorCache>,
    tv_client: Mutex<Option<TvClient>>,
    last_profile: Mutex<Option<Profile>>,
    account_playlist_ids: Mutex<HashSet<String>>,
    pub region: String,
    pub cancel_sign_in: AtomicBool,
}

fn saved_file() -> PathBuf {
    data_dir().join("youtube.json")
}

fn cache_dir() -> PathBuf {
    data_dir().join("cache").join("yt")
}

fn sanitize_video_id(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

fn parse_visitor_data(text: &str) -> Option<String> {
    // Strip XSSI prefix )]}' if present and look for Cg[s-v]... token.
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(24) {
        if bytes[i] == b'C' && bytes[i + 1] == b'g' && matches!(bytes[i + 2], b's'..=b'v') {
            let mut end = i + 3;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'=' {
                    end += 1;
                } else if b == b'%' && end + 2 < bytes.len() && &bytes[end..end + 3] == b"%3D" {
                    end += 3;
                } else {
                    break;
                }
            }
            if end - i >= 23 {
                return Some(text[i..end].to_string());
            }
        }
    }
    None
}

fn parse_tv_base_script(html: &str) -> Option<String> {
    let needle = "/s/_/kabuki/_/js/";
    let mut from = 0;
    while let Some(idx) = html[from..].find(needle).map(|i| i + from) {
        let rest = &html[idx..];
        let end = rest.find(|c: char| matches!(c, '\'' | '"' | '\\' | '<' | ' ')).unwrap_or(rest.len());
        let path = &rest[..end];
        if path.contains("m=base") {
            return Some(format!("https://www.youtube.com{path}"));
        }
        from = idx + needle.len();
    }
    None
}

fn parse_tv_oauth_client(script: &str) -> Option<TvClient> {
    let needle = "clientId:\"";
    let mut from = 0;
    while let Some(idx) = script[from..].find(needle).map(|i| i + from) {
        let id_start = idx + needle.len();
        let Some(id_end_rel) = script[id_start..].find('"') else { break };
        let client_id = &script[id_start..id_start + id_end_rel];
        let after_id = &script[id_start + id_end_rel + 1..];
        if let Some(rest) = after_id.strip_prefix(',') {
            let window = &rest[..rest.len().min(120)];
            if let Some(colon_q) = window.find(":\"") {
                let sec_start = colon_q + 2;
                if let Some(sec_end_rel) = window[sec_start..].find('"') {
                    let client_secret = &window[sec_start..sec_start + sec_end_rel];
                    if client_id.contains(".apps.googleusercontent.com") && !client_secret.is_empty() {
                        return Some(TvClient {
                            id: client_id.to_string(),
                            secret: client_secret.to_string(),
                        });
                    }
                }
            }
        }
        from = id_start;
    }
    None
}

fn append_range(url: &str, start: u64, end: u64) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}range={start}-{end}")
}

fn is_googlevideo(url: &str) -> bool {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|host| host.to_ascii_lowercase().ends_with(".googlevideo.com"))
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let msg = v["error"]["message"]
                .as_str()
                .or(v["error_description"].as_str())
                .unwrap_or("");
            if msg.is_empty() {
                format!("YouTube returned HTTP {code}")
            } else {
                format!("YouTube returned {code}: {msg}")
            }
        }
        ureq::Error::Transport(t) => format!("Network error: {t}"),
    }
}

impl YouTube {
    pub fn new() -> YouTube {
        let saved: Saved = std::fs::read_to_string(saved_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let region = std::env::var("STARLITE_REGION")
            .unwrap_or_else(|_| crate::win::region())
            .to_uppercase();
        let region = if region.len() == 2 { region } else { "US".into() };
        let mut acct_ids = HashSet::new();
        acct_ids.insert("LM".to_string());
        YouTube {
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(20))
                .build(),
            saved: Mutex::new(saved),
            visitor: Mutex::new(VisitorCache { value: None, expires_at: None, failed_at: None }),
            tv_client: Mutex::new(None),
            last_profile: Mutex::new(None),
            account_playlist_ids: Mutex::new(acct_ids),
            region,
            cancel_sign_in: AtomicBool::new(false),
        }
    }

    fn save(&self) {
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(s) = serde_json::to_string_pretty(&*self.saved.lock().unwrap()) {
            let _ = std::fs::write(saved_file(), s);
        }
    }

    pub fn enabled(&self) -> bool {
        !self.saved.lock().unwrap().off
    }

    pub fn set_enabled(&self, on: bool) {
        self.saved.lock().unwrap().off = !on;
        self.save();
    }

    pub fn download_prefs(&self) -> crate::convert::DownloadPrefs {
        self.saved.lock().unwrap().download.clone()
    }

    pub fn set_download_prefs(&self, prefs: crate::convert::DownloadPrefs) {
        self.saved.lock().unwrap().download = prefs;
        self.save();
    }

    pub fn is_signed_in(&self) -> bool {
        self.saved.lock().unwrap().tv_refresh.is_some()
    }

    pub fn account(&self) -> Option<String> {
        let s = self.saved.lock().unwrap();
        s.tv_refresh
            .as_ref()
            .map(|_| s.account.clone().unwrap_or_else(|| "YouTube account".into()))
    }

    pub fn sign_out(&self) {
        let mut s = self.saved.lock().unwrap();
        s.tv_access = None;
        s.tv_refresh = None;
        s.tv_expires_at = 0;
        s.account = None;
        drop(s);
        self.save();
    }

    // ── Visitor Data ───────────────────────────────────────────────

    fn visitor_data(&self) -> String {
        {
            let v = self.visitor.lock().unwrap();
            if let (Some(val), Some(exp)) = (&v.value, v.expires_at) {
                if Instant::now() < exp {
                    return val.clone();
                }
            }
            if let Some(fail) = v.failed_at {
                if fail.elapsed() < VISITOR_COOLDOWN {
                    return v.value.clone().unwrap_or_default();
                }
            }
        }
        let fetched = self
            .agent
            .get("https://www.youtube.com/sw.js_data")
            .set("User-Agent", Profile::WebRemix.user_agent())
            .timeout(Duration::from_secs(8))
            .call()
            .ok()
            .and_then(|r| r.into_string().ok())
            .and_then(|s| parse_visitor_data(&s));
        let mut v = self.visitor.lock().unwrap();
        match fetched {
            Some(val) => {
                v.value = Some(val.clone());
                v.expires_at = Some(Instant::now() + VISITOR_TTL);
                v.failed_at = None;
                val
            }
            None => {
                v.failed_at = Some(Instant::now());
                v.value.clone().unwrap_or_default()
            }
        }
    }

    fn reset_visitor_data(&self) {
        let mut v = self.visitor.lock().unwrap();
        v.value = None;
        v.expires_at = None;
        v.failed_at = None;
    }

    // ── InnerTube Transport ────────────────────────────────────────

    fn post_innertube(&self, endpoint: &str, mut body: Value, profile: Profile, gl: Option<&str>) -> Result<Value, String> {
        let auth = if profile == Profile::TvAccount {
            self.tv_access_token().ok().flatten()
        } else {
            None
        };
        let url = format!("{}/youtubei/v1/{endpoint}?prettyPrint=false", profile.origin());
        let gl = gl.unwrap_or("US");

        for attempt in 0..2 {
            let vd = self.visitor_data();
            let mut payload = body.clone();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "context".into(),
                    json!({
                        "client": profile.client_context(gl, &vd),
                        "user": { "lockedSafetyMode": false },
                    }),
                );
            }
            let mut req = self
                .agent
                .post(&url)
                .set("Content-Type", "application/json")
                .set("Accept", "application/json")
                .set("User-Agent", profile.user_agent())
                .set("x-youtube-client-name", profile.client_id_header())
                .set("x-youtube-client-version", profile.client_version())
                .set("x-origin", profile.origin());
            if !vd.is_empty() {
                req = req.set("x-goog-visitor-id", &vd);
            }
            if let Some(tok) = &auth {
                req = req.set("Authorization", &format!("Bearer {tok}"));
            }
            match req.send_json(payload) {
                Ok(resp) => {
                    let s = resp.into_string().map_err(|e| e.to_string())?;
                    return serde_json::from_str(&s).map_err(|e| format!("Invalid JSON from YouTube: {e}"));
                }
                Err(ureq::Error::Status(401 | 403, _)) if attempt == 0 => {
                    self.reset_visitor_data();
                    body = body.clone();
                    continue;
                }
                Err(e) => return Err(http_err(e)),
            }
        }
        Err("YouTube rejected the session".into())
    }

    // ── Direct Audio Resolution & Chunked Download ───────────────

    fn resolve_with_profile(&self, video_id: &str, profile: Profile) -> Result<ResolvedAudio, String> {
        let body = json!({
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let mut resp = self.post_innertube("player", body.clone(), profile, Some("US"))?;
        if resp["playabilityStatus"]["status"].as_str() == Some("LOGIN_REQUIRED") {
            self.reset_visitor_data();
            resp = self.post_innertube("player", body, profile, Some("US"))?;
        }
        let status = resp["playabilityStatus"]["status"].as_str().unwrap_or("");
        if status != "OK" {
            let reason = resp["playabilityStatus"]["reason"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("Playability status {status}"));
            return Err(reason);
        }

        // Extract direct audio/mp4 (AAC/M4A) formats decodable natively by rodio/symphonia.
        let formats = resp["streamingData"]["adaptiveFormats"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut candidates: Vec<(i64, u64, Option<u64>, String)> = Vec::new();
        for f in &formats {
            let Some(url) = f["url"].as_str().filter(|u| !u.is_empty()) else { continue };
            let mime = f["mimeType"].as_str().unwrap_or("");
            if !mime.starts_with("audio/mp4") {
                continue;
            }
            let itag = f["itag"].as_i64().unwrap_or(0);
            let bitrate = f["bitrate"]
                .as_u64()
                .or_else(|| f["averageBitrate"].as_u64())
                .unwrap_or(0);
            let content_length = f["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| f["contentLength"].as_u64())
                .filter(|&n| n > 0);
            candidates.push((itag, bitrate, content_length, url.to_string()));
        }

        // Prefer itag 140 (128 kbps AAC-LC), then 139, then highest bitrate audio/mp4.
        let best = [140i64, 139]
            .iter()
            .find_map(|&wanted| candidates.iter().find(|c| c.0 == wanted).cloned())
            .or_else(|| candidates.into_iter().max_by_key(|c| c.1))
            .ok_or_else(|| format!("{} returned no direct M4A audio formats", profile.client_name()))?;

        // Probe stream reachability before downloading.
        let offset = best.2.filter(|&len| len > PROBE_OFFSET).map(|_| PROBE_OFFSET).unwrap_or(0);
        let probe_url = append_range(&best.3, offset, offset);
        let probe_resp = self
            .agent
            .get(&probe_url)
            .set("User-Agent", profile.user_agent())
            .timeout(Duration::from_secs(10))
            .call()
            .map_err(|e| format!("Stream probe failed ({e})"))?;
        let _ = probe_resp.into_reader().bytes().next();

        Ok(ResolvedAudio {
            url: best.3,
            content_length: best.2,
            user_agent: profile.user_agent(),
        })
    }

    /// Parallel chunked audio downloader.
    fn download_audio_bytes(&self, stream: &ResolvedAudio) -> Result<Vec<u8>, String> {
        if let Some(total) = stream.content_length.filter(|&n| n > 0 && n <= 128 * 1024 * 1024 && is_googlevideo(&stream.url)) {
            let chunk_count = total.div_ceil(CHUNK_SIZE) as usize;
            let starts: Vec<(u64, u64)> = (0..chunk_count)
                .map(|i| {
                    let s = i as u64 * CHUNK_SIZE;
                    let e = (s + CHUNK_SIZE).min(total) - 1;
                    (s, e)
                })
                .collect();
            let next_idx = Arc::new(AtomicUsize::new(0));
            let failed: Arc<Mutex<Option<String>>> = Arc::default();
            let results: Arc<Mutex<Vec<Option<Vec<u8>>>>> = Arc::new(Mutex::new(vec![None; chunk_count]));
            let workers = CHUNK_WORKERS.min(chunk_count.max(1));

            std::thread::scope(|scope| {
                for _ in 0..workers {
                    let starts = &starts;
                    let next_idx = next_idx.clone();
                    let failed = failed.clone();
                    let results = results.clone();
                    let agent = self.agent.clone();
                    let url = stream.url.as_str();
                    let ua = stream.user_agent;
                    scope.spawn(move || {
                        loop {
                            if failed.lock().unwrap().is_some() {
                                break;
                            }
                            let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                            if idx >= starts.len() {
                                break;
                            }
                            let (s, e) = starts[idx];
                            let expected = (e - s + 1) as usize;
                            let mut chunk_ok = None;
                            let mut last_err = String::new();
                            for _attempt in 0..2 {
                                let ranged = append_range(url, s, e);
                                match agent.get(&ranged).set("User-Agent", ua).timeout(Duration::from_secs(30)).call() {
                                    Ok(resp) => {
                                        let mut buf = Vec::with_capacity(expected);
                                        match resp.into_reader().take(expected as u64 + 1024).read_to_end(&mut buf) {
                                            Ok(_) if buf.len() == expected => {
                                                chunk_ok = Some(buf);
                                                break;
                                            }
                                            Ok(_) => last_err = format!("chunk {s}-{e} short read ({}/{expected})", buf.len()),
                                            Err(err) => last_err = format!("chunk read failed: {err}"),
                                        }
                                    }
                                    Err(err) => last_err = format!("chunk HTTP error: {err}"),
                                }
                            }
                            match chunk_ok {
                                Some(buf) => results.lock().unwrap()[idx] = Some(buf),
                                None => {
                                    *failed.lock().unwrap() = Some(last_err);
                                    break;
                                }
                            }
                        }
                    });
                }
            });

            if let Some(err) = failed.lock().unwrap().take() {
                return Err(err);
            }
            let mut out = Vec::with_capacity(total as usize);
            for part in results.lock().unwrap().iter_mut() {
                if let Some(bytes) = part.take() {
                    out.extend_from_slice(&bytes);
                } else {
                    return Err("Missing audio chunk".into());
                }
            }
            return Ok(out);
        }

        // Single-shot fallback.
        let resp = self
            .agent
            .get(&stream.url)
            .set("User-Agent", stream.user_agent)
            .timeout(Duration::from_secs(60))
            .call()
            .map_err(http_err)?;
        let mut buf = Vec::new();
        resp.into_reader()
            .take(128 * 1024 * 1024)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Audio download failed: {e}"))?;
        if buf.is_empty() {
            return Err("YouTube returned an empty audio stream".into());
        }
        Ok(buf)
    }

    /// Loads playable M4A bytes for `video_id`, serving from disk cache when
    /// available and caching fresh downloads (LRU capped at 250 MB).
    pub fn load_audio(&self, video_id: &str) -> Result<Vec<u8>, String> {
        let vid = sanitize_video_id(video_id);
        let dir = cache_dir();
        let path = dir.join(format!("{vid}.m4a"));
        if let Ok(bytes) = std::fs::read(&path) {
            if !bytes.is_empty() {
                if let Some(remuxed) = crate::m4a::remux_if_fragmented(&bytes) {
                    let _ = std::fs::write(&path, &remuxed);
                    return Ok(remuxed);
                }
                return Ok(bytes);
            }
        }
        // Try profiles in preference order; if chunk download is refused on one
        // profile, automatically fall through to the next profile.
        let mut profiles: Vec<Profile> = Vec::with_capacity(3);
        if let Some(last) = *self.last_profile.lock().unwrap() {
            profiles.push(last);
        }
        for p in PLAYBACK_PROFILES {
            if !profiles.contains(&p) {
                profiles.push(p);
            }
        }
        if self.is_signed_in() && !profiles.contains(&Profile::TvAccount) {
            profiles.push(Profile::TvAccount);
        }
        let mut failures = Vec::new();
        let mut downloaded = None;
        for profile in profiles {
            match self.resolve_with_profile(&vid, profile).and_then(|s| self.download_audio_bytes(&s)) {
                Ok(bytes) => {
                    *self.last_profile.lock().unwrap() = Some(profile);
                    downloaded = Some(bytes);
                    break;
                }
                Err(e) => failures.push(format!("{}: {e}", profile.client_name())),
            }
        }
        let raw_bytes = downloaded.ok_or_else(|| format!("Couldn't stream this YouTube track ({})", failures.join("; ")))?;
        // Remux YouTube's DASH fragmented MP4 into a standard fast-start M4A so
        // rodio/symphonia decodes + seeks cleanly and lofty writes full metadata tags.
        let bytes = crate::m4a::remux_if_fragmented(&raw_bytes).unwrap_or(raw_bytes);
        // Persist in cache (best-effort) and enforce size cap.
        if std::fs::create_dir_all(&dir).is_ok() {
            let tmp = dir.join(format!("{vid}.tmp"));
            if std::fs::write(&tmp, &bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
                trim_cache(&dir, MAX_CACHE_BYTES);
            }
        }
        Ok(bytes)
    }

    /// Enriches missing metadata (e.g. album name from `next`), converts into
    /// the destination format (M4A, MP3, FLAC, WAV, or custom via ffmpeg), and
    /// writes full embedded metadata + cover art into `dst`.
    pub fn download_to_path(&self, track: &Track, dst: &std::path::Path) -> Result<(Track, PathBuf), String> {
        let Some(vid) = track.youtube_id() else {
            return Err("Not a YouTube song".into());
        };
        let mut meta_track = track.clone();
        if meta_track.album.is_none() || meta_track.duration_ms == 0 {
            if let Ok(full) = self.track_details(vid) {
                if meta_track.album.is_none() {
                    meta_track.album = full.album;
                }
                if meta_track.duration_ms == 0 {
                    meta_track.duration_ms = full.duration_ms;
                }
                if meta_track.artwork.is_none() {
                    meta_track.artwork = full.artwork;
                }
            }
        }
        let bytes = self.load_audio(vid)?;
        let cover = meta_track
            .artwork
            .as_deref()
            .and_then(crate::nowplaying::cover_bytes);
        let prefs = self.download_prefs();
        let ext = dst
            .extension()
            .and_then(|e| e.to_str())
            .map(crate::convert::DownloadPrefs::clean_ext)
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| prefs.target_ext());
        crate::convert::save_converted(
            &bytes,
            dst,
            &ext,
            prefs.mp3_bitrate,
            &meta_track.title,
            &meta_track.artist,
            meta_track.album.as_deref(),
            meta_track.permalink.as_deref(),
            cover.as_deref(),
        )?;
        Ok((crate::library::file_track(dst), dst.to_path_buf()))
    }

    /// Saves a YouTube track with full metadata inside `Downloaded songs` using
    /// the configured download format (M4A by default, or MP3/FLAC/WAV/custom).
    pub fn download_to_library(&self, track: &Track) -> Result<(Track, PathBuf), String> {
        let dir = downloads_dir();
        let ext = self.download_prefs().target_ext();
        let name = format!("{} - {}.{ext}", sanitize_filename(&track.artist), sanitize_filename(&track.title));
        let dst = dir.join(truncate_filename(&name, 150));
        self.download_to_path(track, &dst)
    }

    /// Saves a YouTube track with full metadata inside a Navidrome music folder
    /// (`<folder>/<Artist>/<Title>.<ext>`).
    pub fn download_to_folder(&self, track: &Track, folder: &std::path::Path) -> Result<(Track, PathBuf), String> {
        let artist_dir = sanitize_filename(&crate::artists::first(&track.artist));
        let artist_dir = if artist_dir.is_empty() { "YouTube".to_string() } else { artist_dir };
        let ext = self.download_prefs().target_ext();
        let file_name = format!("{}.{ext}", sanitize_filename(&track.title));
        let dst = folder.join(truncate_filename(&artist_dir, 80)).join(truncate_filename(&file_name, 140));
        self.download_to_path(track, &dst)
    }

    /// (cached song count, total bytes).
    pub fn cache_stats(&self) -> (usize, u64) {
        let Ok(rd) = std::fs::read_dir(cache_dir()) else { return (0, 0) };
        let mut count = 0usize;
        let mut bytes = 0u64;
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_file() && e.path().extension().and_then(|s| s.to_str()) == Some("m4a") {
                    count += 1;
                    bytes += m.len();
                }
            }
        }
        (count, bytes)
    }

    pub fn clear_cache(&self) {
        if let Ok(rd) = std::fs::read_dir(cache_dir()) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    // ── YouTube Music Catalog (Search, Explore, Album, Playlist, Artist, Radio) ──

    fn search_raw(&self, query: &str, params: Option<&str>) -> Result<Vec<SearchItem>, String> {
        let mut body = json!({ "query": query });
        if let Some(p) = params {
            body["params"] = json!(p);
        }
        let v = self.post_innertube("search", body, Profile::WebRemix, Some(&self.region))?;
        Ok(map_search_response(&v))
    }

    /// Multi-request ranked catalog search.
    pub fn search(&self, query: &str, filter: SearchFilter) -> Result<YtSearchResults, String> {
        let q = query.trim();
        let mut out = YtSearchResults {
            query: q.to_string(),
            ..Default::default()
        };
        if q.is_empty() {
            return Ok(out);
        }

        let items: Vec<SearchItem> = match filter {
            SearchFilter::All | SearchFilter::Songs => {
                let include_mixed = filter == SearchFilter::All;
                let (r_mixed, r_songs, r_videos) = std::thread::scope(|s| {
                    let h1 = s.spawn(|| self.search_raw(q, None));
                    let h2 = s.spawn(|| self.search_raw(q, SearchFilter::Songs.params()));
                    let h3 = s.spawn(|| self.search_raw(q, Some(VIDEO_SEARCH_PARAMS)));
                    (
                        h1.join().unwrap_or_else(|_| Err("search panicked".into())),
                        h2.join().unwrap_or_else(|_| Err("search panicked".into())),
                        h3.join().unwrap_or_else(|_| Err("search panicked".into())),
                    )
                });
                if r_mixed.is_err() && r_songs.is_err() && r_videos.is_err() {
                    return Err(r_songs.unwrap_err());
                }
                let mixed = r_mixed.unwrap_or_default();
                let songs: Vec<Track> = r_songs
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|i| match i { SearchItem::Track(t) => Some(t), _ => None })
                    .collect();
                let videos: Vec<Track> = r_videos
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|i| match i { SearchItem::Track(t) => Some(t), _ => None })
                    .collect();

                let mut enrich: HashMap<String, Track> = HashMap::new();
                for t in songs.iter().chain(videos.iter()) {
                    enrich.entry(t.id.clone()).or_insert_with(|| t.clone());
                }

                let mut merged = Vec::new();
                let mut seen = HashSet::new();
                let mut add = |item: SearchItem| {
                    if !seen.insert(item.dedup_key()) {
                        return;
                    }
                    match item {
                        SearchItem::Track(mut t) => {
                            if t.duration_ms == 0 {
                                if let Some(d) = enrich.get(&t.id) {
                                    if d.duration_ms > 0 {
                                        t = d.clone();
                                    }
                                }
                            }
                            merged.push(SearchItem::Track(t));
                        }
                        other => merged.push(other),
                    }
                };

                let top = mixed.first().cloned();
                if let Some(ref tr) = top {
                    out.top_result = Some(tr.clone());
                }
                out.preview_video_id = videos
                    .iter()
                    .find(|v| !is_junk_video(&v.title, q) && matches_query_well(q, &v.title, &v.artist))
                    .or_else(|| videos.first())
                    .or_else(|| songs.first())
                    .and_then(|t| t.youtube_id().map(String::from));
                if include_mixed {
                    if let Some(ref t) = top {
                        if !matches!(t, SearchItem::Track(_)) {
                            add(t.clone());
                        }
                    }
                }
                for t in songs.iter().filter(|t| matches_query_well(q, &t.title, &t.artist)) {
                    add(SearchItem::Track(t.clone()));
                }
                if include_mixed {
                    for m in mixed {
                        add(m);
                    }
                } else if let Some(SearchItem::Track(t)) = top {
                    if matches_query_well(q, &t.title, &t.artist) && !is_junk_video(&t.title, q) {
                        add(SearchItem::Track(t));
                    }
                }
                for v in videos
                    .iter()
                    .filter(|v| !is_junk_video(&v.title, q) && matches_query_well(q, &v.title, &v.artist))
                {
                    add(SearchItem::Track(v.clone()));
                }
                for t in songs.iter().filter(|t| !matches_query_well(q, &t.title, &t.artist)) {
                    add(SearchItem::Track(t.clone()));
                }
                merged
            }
            SearchFilter::Albums | SearchFilter::Artists | SearchFilter::Playlists => {
                let (r_mixed, r_typed) = std::thread::scope(|s| {
                    let h1 = s.spawn(|| self.search_raw(q, None));
                    let h2 = s.spawn(|| self.search_raw(q, filter.params()));
                    (
                        h1.join().unwrap_or_else(|_| Err("search panicked".into())),
                        h2.join().unwrap_or_else(|_| Err("search panicked".into())),
                    )
                });
                if r_mixed.is_err() && r_typed.is_err() {
                    return Err(r_typed.unwrap_err());
                }
                let mixed = r_mixed.unwrap_or_default();
                let typed = r_typed.unwrap_or_default();
                let matches_filter = |item: &SearchItem| match (filter, item) {
                    (SearchFilter::Albums, SearchItem::Album(_)) => true,
                    (SearchFilter::Artists, SearchItem::Artist(_)) => true,
                    (SearchFilter::Playlists, SearchItem::Playlist(_)) => true,
                    _ => false,
                };
                let mut merged = Vec::new();
                let mut seen = HashSet::new();
                if let Some(first) = mixed.first().filter(|i| matches_filter(i)) {
                    if seen.insert(first.dedup_key()) {
                        merged.push(first.clone());
                    }
                }
                for item in typed.into_iter().filter(|i| matches_filter(i)) {
                    if seen.insert(item.dedup_key()) {
                        merged.push(item);
                    }
                }
                merged
            }
        };

        for item in items {
            match item {
                SearchItem::Track(t) => out.tracks.push(t),
                SearchItem::Album(a) => out.albums.push(a),
                SearchItem::Artist(a) => out.artists.push(a),
                SearchItem::Playlist(p) => out.playlists.push(p),
            }
        }
        if out.top_result.is_none() {
            out.top_result = out
                .tracks
                .first()
                .cloned()
                .map(SearchItem::Track)
                .or_else(|| out.artists.first().cloned().map(SearchItem::Artist))
                .or_else(|| out.albums.first().cloned().map(SearchItem::Album))
                .or_else(|| out.playlists.first().cloned().map(SearchItem::Playlist));
        }
        if out.preview_video_id.is_none() {
            out.preview_video_id = out.tracks.first().and_then(|t| t.youtube_id().map(String::from));
        }
        Ok(out)
    }

    /// Explore feed: Trending songs, New Albums & Singles, Chart Playlists,
    /// plus Your YouTube Playlists if signed in — zero API key required.
    pub fn explore(&self) -> Result<YtExploreData, String> {
        let (r_explore, r_charts, r_account) = std::thread::scope(|s| {
            let h1 = s.spawn(|| {
                self.post_innertube("browse", json!({ "browseId": "FEmusic_explore" }), Profile::WebRemix, Some(&self.region))
            });
            let h2 = s.spawn(|| {
                self.post_innertube("browse", json!({ "browseId": "FEmusic_charts" }), Profile::WebRemix, Some(&self.region))
            });
            let h3 = s.spawn(|| {
                if self.is_signed_in() {
                    self.fetch_account_playlists().unwrap_or_default()
                } else {
                    Vec::new()
                }
            });
            (
                h1.join().unwrap_or_else(|_| Err("explore failed".into())),
                h2.join().unwrap_or_else(|_| Err("charts failed".into())),
                h3.join().unwrap_or_default(),
            )
        });

        if r_explore.is_err() && r_charts.is_err() {
            return Err(r_explore.unwrap_err());
        }

        let mut data = YtExploreData {
            account_playlists: r_account,
            ..Default::default()
        };
        let mut seen_t = HashSet::new();
        let mut seen_a = HashSet::new();
        let mut seen_p = HashSet::new();

        for body in [r_explore.ok(), r_charts.ok()].into_iter().flatten() {
            let (tracks, albums, playlists) = map_explore_shelves(&body);
            for t in tracks {
                if seen_t.insert(t.id.clone()) {
                    data.trending.push(t);
                }
            }
            for a in albums {
                if seen_a.insert(a.id.clone()) {
                    data.albums.push(a);
                }
            }
            for p in playlists {
                if seen_p.insert(p.id.clone()) {
                    data.playlists.push(p);
                }
            }
        }

        // If charts gave few playlists, enrich with a quick top-hits playlist search.
        if data.playlists.len() < 8 {
            if let Ok(extra) = self.search_raw("Top Hits", SearchFilter::Playlists.params()) {
                for item in extra {
                    if let SearchItem::Playlist(p) = item {
                        if seen_p.insert(p.id.clone()) {
                            data.playlists.push(p);
                        }
                    }
                }
            }
        }

        Ok(data)
    }

    /// Resolves a single track's metadata via `next` (with search fallback).
    pub fn track_details(&self, video_id: &str) -> Result<Track, String> {
        let vid = sanitize_video_id(video_id);
        if let Ok(v) = self.post_innertube("next", json!({ "videoId": vid }), Profile::WebRemix, Some(&self.region)) {
            let items = get_queue_items(&v);
            let picked = items
                .iter()
                .find(|it| it["playlistPanelVideoRenderer"]["selected"].as_bool() == Some(true))
                .or_else(|| items.iter().find(|it| it["playlistPanelVideoRenderer"]["videoId"].as_str() == Some(&vid)))
                .or_else(|| items.first());
            if let Some(raw) = picked {
                if let Some(t) = map_radio_track(raw) {
                    return Ok(t);
                }
            }
        }
        if let Ok(sr) = self.search(&vid, SearchFilter::Songs) {
            if let Some(t) = sr.tracks.into_iter().find(|t| t.youtube_id() == Some(vid.as_str())) {
                return Ok(t);
            }
        }
        Ok(make_youtube_track(&vid, "YouTube Track".into(), "YouTube".into(), None, None, 0))
    }

    /// Loads an album (`MPREb_...` or `OLAK5uy_...`), returning its header and tracks.
    pub fn album_details(&self, album_id: &str) -> Result<(RemotePlaylist, Vec<Track>), String> {
        let browse_id = if album_id.starts_with("OLAK5uy_") {
            let v = self.post_innertube("browse", json!({ "browseId": format!("VL{album_id}") }), Profile::WebRemix, Some(&self.region))?;
            let s = v.to_string();
            if let Some(idx) = s.find("MPREb_") {
                let rest = &s[idx..];
                let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len());
                rest[..end].to_string()
            } else {
                format!("VL{album_id}")
            }
        } else {
            album_id.to_string()
        };

        let body = self.post_innertube("browse", json!({ "browseId": browse_id }), Profile::WebRemix, Some(&self.region))?;
        map_album_details(&browse_id, &body)
            .or_else(|| map_playlist_details(&browse_id, &body))
            .ok_or_else(|| "Album not found on YouTube Music".into())
    }

    /// Loads a playlist (account playlist via TV browse if owned, else public
    /// `WEB_REMIX` browse with full continuation pagination up to 50 pages).
    pub fn playlist_details(&self, playlist_id: &str) -> Result<(RemotePlaylist, Vec<Track>), String> {
        let clean_id = playlist_id.trim_start_matches("VL");
        let is_own = self.is_signed_in()
            && (clean_id.eq_ignore_ascii_case("LM")
                || self.account_playlist_ids.lock().unwrap().contains(clean_id));
        if is_own {
            if let Ok(Some(res)) = self.fetch_account_playlist_details(clean_id) {
                return Ok(res);
            }
        }

        // Album browse IDs opened via playlist path still work cleanly.
        if clean_id.starts_with("MPREb_") {
            return self.album_details(clean_id);
        }

        let browse_id = if clean_id.starts_with("VL")
            || clean_id.starts_with("MPRE")
            || clean_id.starts_with("UC")
            || clean_id.starts_with("FE")
        {
            clean_id.to_string()
        } else {
            format!("VL{clean_id}")
        };
        let first = self.post_innertube("browse", json!({ "browseId": browse_id }), Profile::WebRemix, Some(&self.region))?;
        let (mut pl, mut tracks) = map_playlist_details(clean_id, &first)
            .ok_or_else(|| "Playlist not found on YouTube Music".to_string())?;

        let mut seen: HashSet<String> = tracks.iter().map(|t| t.id.clone()).collect();
        let mut token = extract_continuation_token(&first);
        let mut page = 0;
        while let Some(tok) = token {
            if page >= MAX_CONTINUATION_PAGES {
                break;
            }
            page += 1;
            let Ok(next_body) = self.post_innertube("browse", json!({ "continuation": tok }), Profile::WebRemix, Some(&self.region)) else {
                break;
            };
            let before = tracks.len();
            for t in map_browse_tracks(&next_body, &[]) {
                if seen.insert(t.id.clone()) {
                    tracks.push(t);
                }
            }
            let next_tok = extract_continuation_token(&next_body);
            if next_tok.as_deref() == Some(tok.as_str()) || tracks.len() == before {
                break;
            }
            token = next_tok;
        }
        pl.track_count = pl.track_count.max(tracks.len() as u64);
        Ok((pl, tracks))
    }

    /// Loads a full YouTube Music artist page (top songs, full songs shelf,
    /// albums & singles, plus `WEB` channel uploads fallback).
    pub fn artist_details(&self, artist_id: &str) -> Result<YtArtistDetails, String> {
        let body = self.post_innertube("browse", json!({ "browseId": artist_id }), Profile::WebRemix, Some(&self.region))?;
        let mut details = map_artist_details(artist_id, &body)
            .ok_or_else(|| "Artist not found on YouTube Music".to_string())?;

        // Load full top songs list if the artist page links to one.
        if let Some((bid, params)) = get_artist_top_songs_browse(&body) {
            let mut req = json!({ "browseId": bid });
            if let Some(p) = params {
                req["params"] = json!(p);
            }
            if let Ok(tracks_body) = self.post_innertube("browse", req, Profile::WebRemix, Some(&self.region)) {
                let all = map_browse_tracks(&tracks_body, std::slice::from_ref(&details.name));
                if !all.is_empty() {
                    details.tracks = all;
                }
            }
        }

        // Channel uploads fallback.
        if details.tracks.is_empty() && artist_id.starts_with("UC") && artist_id.len() == 24 {
            let uploads_id = format!("VLUU{}", &artist_id[2..]);
            if let Ok(up_body) = self.post_innertube("browse", json!({ "browseId": uploads_id }), Profile::Web, Some(&self.region)) {
                let ups = map_channel_uploads(&up_body, &details.name);
                if !ups.is_empty() {
                    details.tracks = ups;
                }
            }
        }

        Ok(details)
    }

    /// YouTube Music radio mix (`RDAMVM<video_id>`) from any track.
    pub fn radio(&self, video_id: &str, limit: usize) -> Result<Vec<Track>, String> {
        let vid = sanitize_video_id(video_id);
        let resp = self.post_innertube(
            "next",
            json!({ "videoId": vid, "playlistId": format!("RDAMVM{vid}") }),
            Profile::WebRemix,
            Some(&self.region),
        )?;
        let mut raw_items = get_queue_items(&resp);
        if raw_items.is_empty() {
            let resp2 = self.post_innertube("next", json!({ "videoId": vid }), Profile::WebRemix, Some(&self.region))?;
            raw_items = get_queue_items(&resp2);
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for raw in raw_items {
                if let Some(t) = map_radio_track(raw) {
                    if seen.insert(t.id.clone()) {
                        out.push(t);
                    }
                    if out.len() >= limit {
                        break;
                    }
                }
            }
            return Ok(out);
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for raw in raw_items {
            if let Some(t) = map_radio_track(raw) {
                if seen.insert(t.id.clone()) {
                    out.push(t);
                }
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    // ── YouTube TV Device-Code OAuth Sign-In ─────────────────────

    fn get_tv_oauth_client(&self) -> Result<TvClient, String> {
        if let Some(c) = self.tv_client.lock().unwrap().clone() {
            return Ok(c);
        }
        {
            let s = self.saved.lock().unwrap();
            if let (Some(id), Some(secret)) = (&s.tv_client_id, &s.tv_client_secret) {
                let c = TvClient { id: id.clone(), secret: secret.clone() };
                *self.tv_client.lock().unwrap() = Some(c.clone());
                return Ok(c);
            }
        }
        let html = self
            .agent
            .get(TV_PAGE_URL)
            .set("User-Agent", Profile::TvAccount.user_agent())
            .timeout(Duration::from_secs(15))
            .call()
            .map_err(http_err)?
            .into_string()
            .map_err(|e| e.to_string())?;
        let script_url = parse_tv_base_script(&html).ok_or("Couldn't find YouTube TV sign-in script")?;
        let script = self
            .agent
            .get(&script_url)
            .set("User-Agent", Profile::TvAccount.user_agent())
            .timeout(Duration::from_secs(20))
            .call()
            .map_err(http_err)?
            .into_string()
            .map_err(|e| e.to_string())?;
        let client = parse_tv_oauth_client(&script).ok_or("Couldn't extract YouTube TV sign-in client")?;
        *self.tv_client.lock().unwrap() = Some(client.clone());
        {
            let mut s = self.saved.lock().unwrap();
            s.tv_client_id = Some(client.id.clone());
            s.tv_client_secret = Some(client.secret.clone());
        }
        self.save();
        Ok(client)
    }

    /// Step 1 of TV Device Flow: gets a short user code + activation URL.
    pub fn request_tv_device_code(&self) -> Result<TvDeviceCode, String> {
        self.cancel_sign_in.store(false, Ordering::SeqCst);
        let client = self.get_tv_oauth_client()?;
        let resp = self
            .agent
            .post(DEVICE_CODE_URL)
            .set("Content-Type", "application/json")
            .send_json(json!({
                "client_id": client.id,
                "scope": TV_SCOPE,
                "device_id": random_uuid(),
                "device_model": "ytlr::",
            }))
            .map_err(http_err)?
            .into_string()
            .map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
        let device_code = v["device_code"].as_str().ok_or("Missing device code")?.to_string();
        let user_code = v["user_code"].as_str().ok_or("Missing user code")?.to_string();
        let verification_url = v["verification_url"].as_str().ok_or("Missing verification URL")?.to_string();
        let activation_url = format!("{verification_url}?user_code={}", enc(&user_code));
        let expires_in = v["expires_in"].as_u64().unwrap_or(1800);
        let interval_secs = v["interval"].as_u64().unwrap_or(5).max(2);
        Ok(TvDeviceCode {
            device_code,
            user_code,
            activation_url,
            expires_at: now_secs() + expires_in,
            interval_secs,
        })
    }

    /// Step 2 of TV Device Flow: polls until granted, cancelled, or expired.
    pub fn poll_tv_sign_in(&self, code: &TvDeviceCode) -> Result<String, String> {
        let client = self.get_tv_oauth_client()?;
        let mut interval = code.interval_secs;
        while now_secs() < code.expires_at {
            for _ in 0..(interval * 4) {
                if self.cancel_sign_in.load(Ordering::SeqCst) {
                    return Err("Sign-in cancelled".into());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let body = json!({
                "client_id": client.id,
                "client_secret": client.secret,
                "code": code.device_code,
                "grant_type": DEVICE_GRANT,
            });
            let v: Value = match self.agent.post(TV_TOKEN_URL).set("Content-Type", "application/json").send_json(body) {
                Ok(r) => serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or(Value::Null),
                Err(ureq::Error::Status(_, r)) => serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or(Value::Null),
                Err(e) => return Err(http_err(e)),
            };
            if let Some(err) = v["error"].as_str() {
                match err {
                    "authorization_pending" => continue,
                    "slow_down" => {
                        interval += 5;
                        continue;
                    }
                    "access_denied" => return Err("Sign-in was declined".into()),
                    "expired_token" => return Err("Sign-in code expired. Try again.".into()),
                    other => return Err(format!("YouTube sign-in failed ({other})")),
                }
            }
            let access = v["access_token"].as_str().ok_or("Missing access token")?.to_string();
            let refresh = v["refresh_token"].as_str().ok_or("Missing refresh token")?.to_string();
            let expires_in = v["expires_in"].as_u64().unwrap_or(3600);
            {
                let mut s = self.saved.lock().unwrap();
                s.tv_access = Some(access);
                s.tv_refresh = Some(refresh);
                s.tv_expires_at = now_secs() + expires_in;
            }
            self.save();

            let name = self
                .fetch_account_name()
                .ok()
                .flatten()
                .unwrap_or_else(|| "YouTube account".into());
            self.saved.lock().unwrap().account = Some(name.clone());
            self.save();
            return Ok(name);
        }
        Err("Sign-in code expired. Try again.".into())
    }

    fn tv_access_token(&self) -> Result<Option<String>, String> {
        let (access, refresh, exp) = {
            let s = self.saved.lock().unwrap();
            (s.tv_access.clone(), s.tv_refresh.clone(), s.tv_expires_at)
        };
        let Some(refresh) = refresh else { return Ok(None) };
        if let Some(a) = access.filter(|_| exp > now_secs() + 60) {
            return Ok(Some(a));
        }
        let client = self.get_tv_oauth_client()?;
        let v: Value = self
            .agent
            .post(TV_TOKEN_URL)
            .set("Content-Type", "application/json")
            .send_json(json!({
                "client_id": client.id,
                "client_secret": client.secret,
                "refresh_token": refresh,
                "grant_type": "refresh_token",
            }))
            .map_err(http_err)?
            .into_json()
            .map_err(|e| e.to_string())?;
        let access = v["access_token"].as_str().ok_or("Failed to refresh YouTube token")?.to_string();
        let expires_in = v["expires_in"].as_u64().unwrap_or(3600);
        {
            let mut s = self.saved.lock().unwrap();
            s.tv_access = Some(access.clone());
            s.tv_expires_at = now_secs() + expires_in;
        }
        self.save();
        Ok(Some(access))
    }

    fn fetch_account_name(&self) -> Result<Option<String>, String> {
        let body = self.post_innertube(
            "account/accounts_list",
            json!({
                "accountReadMask": {
                    "returnOwner": true,
                    "returnBrandAccounts": true,
                    "returnPersonaAccounts": false,
                },
                "callCircumstance": "SWITCHING_USERS_FULL",
            }),
            Profile::TvAccount,
            Some("US"),
        )?;
        Ok(parse_account_name(&body))
    }

    /// Loads the signed-in user's YouTube playlists + Liked Music via TV browse.
    pub fn fetch_account_playlists(&self) -> Result<Vec<RemotePlaylist>, String> {
        if !self.is_signed_in() {
            return Ok(Vec::new());
        }
        let mut page = self.post_innertube(
            "browse",
            json!({ "browseId": "FEmusic_liked_playlists" }),
            Profile::TvAccount,
            Some(&self.region),
        )?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for p in 0..10 {
            let before = out.len();
            for tile in parse_tv_tiles(&page, "playlist") {
                if seen.insert(tile.id.clone()) {
                    out.push(RemotePlaylist {
                        permalink: Some(format!("https://music.youtube.com/playlist?list={}", tile.id)),
                        id: tile.id,
                        title: tile.title,
                        artist: tile.subtitle.unwrap_or_else(|| "Your YouTube".into()),
                        artwork: tile.artwork,
                        track_count: 0,
                    });
                }
            }
            let Some(tok) = extract_continuation_token(&page) else { break };
            if p > 0 && out.len() == before {
                break;
            }
            let Ok(next) = self.post_innertube("browse", json!({ "continuation": tok }), Profile::TvAccount, Some(&self.region)) else {
                break;
            };
            page = next;
        }
        let mut ids = self.account_playlist_ids.lock().unwrap();
        for pl in &out {
            ids.insert(pl.id.clone());
        }
        Ok(out)
    }

    fn fetch_account_playlist_details(&self, playlist_id: &str) -> Result<Option<(RemotePlaylist, Vec<Track>)>, String> {
        let browse_id = if playlist_id.starts_with("VL") {
            playlist_id.to_string()
        } else {
            format!("VL{playlist_id}")
        };
        let first = self.post_innertube("browse", json!({ "browseId": browse_id }), Profile::TvAccount, Some(&self.region))?;
        let title = ytmusic::find_first(&first, "entityMetadataRenderer")
            .and_then(|e| e.get("title"))
            .and_then(ytmusic::get_text)
            .unwrap_or_else(|| if playlist_id == "LM" { "YouTube Liked Music".into() } else { "YouTube Playlist".into() });
        let mut page = first;
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        for p in 0..50 {
            let before = tracks.len();
            for tile in parse_tv_tiles(&page, "video") {
                if seen.insert(tile.id.clone()) {
                    let artist = tile.subtitle.map(|s| clean_artist(&s)).unwrap_or_else(|| "YouTube".into());
                    tracks.push(make_youtube_track(&tile.id, tile.title, artist, None, tile.artwork, tile.duration_ms));
                }
            }
            let Some(tok) = extract_continuation_token(&page) else { break };
            if p > 0 && tracks.len() == before {
                break;
            }
            let Ok(next) = self.post_innertube("browse", json!({ "continuation": tok }), Profile::TvAccount, Some(&self.region)) else {
                break;
            };
            page = next;
        }
        if tracks.is_empty() {
            return Ok(None);
        }
        let clean_id = playlist_id.trim_start_matches("VL").to_string();
        let pl = RemotePlaylist {
            permalink: Some(format!("https://music.youtube.com/playlist?list={clean_id}")),
            id: clean_id,
            title,
            artist: self.account().unwrap_or_else(|| "Your YouTube".into()),
            artwork: tracks.first().and_then(|t| t.artwork.clone()),
            track_count: tracks.len() as u64,
        };
        Ok(Some((pl, tracks)))
    }
}

pub fn sanitize_filename(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() { '_' } else { c })
        .collect();
    cleaned.trim().trim_matches('.').to_string()
}

pub fn truncate_filename(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    if let Some((stem, ext)) = s.rsplit_once('.') {
        let keep = max_chars.saturating_sub(ext.chars().count() + 1);
        let head: String = stem.chars().take(keep).collect();
        format!("{head}.{ext}")
    } else {
        s.chars().take(max_chars).collect()
    }
}

fn trim_cache(dir: &std::path::Path, max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            if !m.is_file() {
                return None;
            }
            Some((e.path(), m.len(), m.modified().unwrap_or(UNIX_EPOCH)))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max_bytes {
        return;
    }
    // Remove oldest files first.
    files.sort_by_key(|f| f.2);
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_visitor_data_from_sw_js_data() {
        let sample = ")]}'\n[[[1,2,[[\"CgswSVBJbkRFMTdSTSjAzoDZBg%3D%3D\"]]]]]";
        assert_eq!(parse_visitor_data(sample).as_deref(), Some("CgswSVBJbkRFMTdSTSjAzoDZBg%3D%3D"));
    }

    #[test]
    fn parses_tv_script_and_credentials() {
        let html = r#"<script src="/s/_/kabuki/_/js/k=kabuki.base/m=base"></script>"#;
        assert_eq!(
            parse_tv_base_script(html).as_deref(),
            Some("https://www.youtube.com/s/_/kabuki/_/js/k=kabuki.base/m=base")
        );
        let js = r#"foo={clientId:"123456.apps.googleusercontent.com",secret:"GOCSPX-abc123"}"#;
        let c = parse_tv_oauth_client(js).unwrap();
        assert_eq!(c.id, "123456.apps.googleusercontent.com");
        assert_eq!(c.secret, "GOCSPX-abc123");
    }

    /// Live smoke test: `cargo test -- --ignored live_youtube_pipeline --nocapture`
    #[test]
    #[ignore]
    fn live_youtube_pipeline() {
        let yt = YouTube::new();
        let ex = yt.explore().expect("explore");
        eprintln!(
            "Explore: {} trending, {} albums, {} playlists",
            ex.trending.len(),
            ex.albums.len(),
            ex.playlists.len()
        );
        assert!(!ex.trending.is_empty(), "trending should not be empty");
        assert!(!ex.playlists.is_empty(), "playlists should not be empty");

        let sr = yt.search("Daft Punk Get Lucky", SearchFilter::All).expect("search");
        eprintln!(
            "Search: {} tracks, {} albums, {} artists, {} playlists",
            sr.tracks.len(),
            sr.albums.len(),
            sr.artists.len(),
            sr.playlists.len()
        );
        assert!(!sr.tracks.is_empty(), "search tracks should not be empty");
        let first = &sr.tracks[0];
        let vid = first.youtube_id().expect("video id");
        let bytes = yt.load_audio(vid).expect("load_audio");
        eprintln!("Downloaded {} bytes for '{}' by '{}'", bytes.len(), first.title, first.artist);
        let dec = crate::m4a::M4aDecoder::new(bytes.clone()).expect("M4aDecoder decode");
        use rodio::Source;
        eprintln!("Decoded audio: {} Hz, {} ch, dur={:?}", dec.sample_rate(), dec.channels(), dec.total_duration());
        // Verify UniformSourceIterator pulls continuous audio (not stopping after 1 AAC packet!).
        let pulled = rodio::source::UniformSourceIterator::<_, f32>::new(dec, 2, 48_000).take(100_000).count();
        assert_eq!(pulled, 100_000, "UniformSourceIterator must pull continuous samples");

        // Test full metadata writing + reading round-trip on a temp file.
        let tmp = std::env::temp_dir().join("starlite_yt_tag_test.m4a");
        let (tagged_track, _) = yt.download_to_path(first, &tmp).expect("download_to_path");
        let meta = crate::meta::read(&tmp);
        let _ = std::fs::remove_file(&tmp);
        eprintln!("Round-trip tags: title={:?} artist={:?} album={:?} cover={:?}", meta.title, meta.artist, meta.album, meta.cover.is_some());
        assert_eq!(meta.title.as_deref(), Some(first.title.as_str()));
        assert!(meta.artist.is_some());
        assert!(meta.cover.is_some());
        assert!(!tagged_track.title.is_empty());
    }
}
