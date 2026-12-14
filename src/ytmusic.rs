//! YouTube Music InnerTube response mappers, search ranking, and URL parsing.
//!
//! Pure-Rust InnerTube parsers and mappers so Starlite runs without any
//! Starlite can browse charts, search songs/albums/artists/playlists, load
//! full paginated playlists/albums/artists, and start radio mixes directly
//! via InnerTube with zero API keys.

use std::collections::HashSet;

use serde_json::Value;

use crate::library::{Source, Track};
use crate::youtube::{RemotePlaylist, YtAlbumCard, YtArtistCard, YtArtistDetails};

/// Search filter tabs for YouTube Music catalog search.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SearchFilter {
    #[default]
    All,
    Songs,
    Albums,
    Artists,
    Playlists,
}

impl SearchFilter {
    pub const ALL: [SearchFilter; 5] = [
        SearchFilter::All,
        SearchFilter::Songs,
        SearchFilter::Albums,
        SearchFilter::Artists,
        SearchFilter::Playlists,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SearchFilter::All => "All",
            SearchFilter::Songs => "Songs",
            SearchFilter::Albums => "Albums",
            SearchFilter::Artists => "Artists",
            SearchFilter::Playlists => "Playlists",
        }
    }

    pub fn params(self) -> Option<&'static str> {
        match self {
            SearchFilter::All => None,
            SearchFilter::Songs => Some("EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D"),
            SearchFilter::Albums => Some("EgWKAQIYAWoKEAkQBRAKEAMQBA%3D%3D"),
            SearchFilter::Artists => Some("EgWKAQIgAWoKEAkQBRAKEAMQBA%3D%3D"),
            SearchFilter::Playlists => Some("EgWKAQIoAWoKEAkQBRAKEAMQBA%3D%3D"),
        }
    }
}

pub const VIDEO_SEARCH_PARAMS: &str = "EgWKAQIQAWoKEAkQBRAKEAMQBA%3D%3D";

/// A single mapped item from YouTube Music search.
#[derive(Clone, Debug)]
pub enum SearchItem {
    Track(Track),
    Album(YtAlbumCard),
    Artist(YtArtistCard),
    Playlist(RemotePlaylist),
}

impl SearchItem {
    pub fn dedup_key(&self) -> String {
        match self {
            SearchItem::Track(t) => format!("track:{}", t.id),
            SearchItem::Album(a) => format!("album:{}", a.id),
            SearchItem::Artist(a) => format!("artist:{}", a.id),
            SearchItem::Playlist(p) => format!("playlist:{}", p.id),
        }
    }
}

// ── JSON traversal helpers ─────────────────────────────────────────

pub fn find_first<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get(key) {
                if v.is_object() {
                    return Some(v);
                }
            }
            for v in map.values() {
                if let Some(found) = find_first(v, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_first(v, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

pub fn walk_objects<'a, F>(value: &'a Value, visitor: &mut F)
where
    F: FnMut(&'a serde_json::Map<String, Value>) -> bool,
{
    match value {
        Value::Object(map) => {
            if visitor(map) {
                return;
            }
            for v in map.values() {
                walk_objects(v, visitor);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                walk_objects(v, visitor);
            }
        }
        _ => {}
    }
}

pub fn collect_by_key<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    let mut out = Vec::new();
    walk_objects(value, &mut |map| {
        if let Some(v) = map.get(key) {
            out.push(v);
        }
        false
    });
    out
}

pub fn get_runs(value: &Value) -> Vec<&Value> {
    value
        .get("runs")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.is_object()).collect())
        .unwrap_or_default()
}

pub fn get_text(value: &Value) -> Option<String> {
    if let Some(s) = value.get("simpleText").and_then(Value::as_str) {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let runs = get_runs(value);
    if runs.is_empty() {
        return None;
    }
    let mut out = String::new();
    for r in runs {
        if let Some(t) = r.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn get_browse_endpoint(value: &Value) -> Option<&Value> {
    value.get("navigationEndpoint")?.get("browseEndpoint")
}

pub fn get_page_type(endpoint: Option<&Value>) -> Option<&str> {
    endpoint?
        .get("browseEndpointContextSupportedConfigs")?
        .get("browseEndpointContextMusicConfig")?
        .get("pageType")?
        .as_str()
}

pub fn run_page_type(run: &Value) -> Option<&str> {
    get_page_type(get_browse_endpoint(run))
}

fn is_artist_page(page_type: Option<&str>) -> bool {
    matches!(page_type, Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL"))
}

pub fn runs_to_artists(runs: &[&Value], only_artist_page: bool) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for run in runs {
        let ep = get_browse_endpoint(run);
        let pt = get_page_type(ep);
        let ok = if only_artist_page {
            pt == Some("MUSIC_PAGE_TYPE_ARTIST")
        } else {
            is_artist_page(pt)
        };
        if ok {
            if let (Some(id), Some(name)) = (
                ep.and_then(|e| e.get("browseId")).and_then(Value::as_str),
                run.get("text").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
            ) {
                out.push((id.to_string(), name.to_string()));
            }
        }
    }
    out
}

pub fn runs_to_album(runs: &[&Value]) -> Option<(String, String)> {
    for run in runs {
        if run_page_type(run) == Some("MUSIC_PAGE_TYPE_ALBUM") {
            let ep = get_browse_endpoint(run)?;
            let id = ep.get("browseId")?.as_str()?;
            let title = run.get("text")?.as_str()?.trim();
            if !title.is_empty() {
                return Some((id.to_string(), title.to_string()));
            }
        }
    }
    None
}

pub fn year_from_runs(value: &Value) -> Option<u32> {
    for run in get_runs(value) {
        if let Some(t) = run.get("text").and_then(Value::as_str) {
            let t = t.trim();
            if t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(y) = t.parse::<u32>() {
                    return Some(y);
                }
            }
        }
    }
    None
}

// ── Thumbnails & artwork normalization ─────────────────────────────

fn is_artwork_host(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("googleusercontent.com") || lower.contains("yt3.ggpht.com")
}

pub fn to_square_artwork_url(url: &str, size: u32) -> String {
    if !is_artwork_host(url) {
        return url.to_string();
    }
    let suffix = if size == 0 { "=s0".to_string() } else { format!("=w{size}-h{size}-l90-rj") };
    if let Some(pos) = url.rfind("=w") {
        let rest = &url[pos + 2..];
        if rest.contains("-h") {
            return format!("{}{}", &url[..pos], suffix);
        }
    }
    if let Some(pos) = url.rfind("=s") {
        let rest = &url[pos + 2..];
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return format!("{}{}", &url[..pos], suffix);
        }
    }
    format!("{url}{suffix}")
}

pub fn cover_from_thumbnail(thumbnail: &Value, is_artist: bool) -> Option<String> {
    let inner = thumbnail
        .get("musicThumbnailRenderer")
        .and_then(|r| r.get("thumbnail"))
        .unwrap_or(thumbnail);
    let thumbs = inner.get("thumbnails").and_then(Value::as_array)?;
    let mut entries: Vec<(&str, u64, u64)> = thumbs
        .iter()
        .filter_map(|e| {
            let url = e.get("url")?.as_str()?;
            let w = e.get("width").and_then(Value::as_u64).unwrap_or(0);
            let h = e.get("height").and_then(Value::as_u64).unwrap_or(0);
            Some((url, w, h))
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    entries.sort_by(|a, b| b.1.max(b.2).cmp(&a.1.max(a.2)));
    let size = if is_artist { 512 } else { 512 };
    if let Some((url, _, _)) = entries
        .iter()
        .find(|(u, w, h)| (*w > 0 && *h > 0 && w == h) || is_artwork_host(u))
    {
        return Some(to_square_artwork_url(url, size));
    }
    let (url, _, _) = entries[0];
    if is_artist && is_artwork_host(url) {
        Some(to_square_artwork_url(url, size))
    } else {
        Some(url.to_string())
    }
}

pub fn video_thumbnail_url(video_id: &str) -> String {
    format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")
}

pub fn microformat_cover(body: &Value, is_artist: bool) -> Option<String> {
    let thumb = find_first(body, "microformatDataRenderer")?.get("thumbnail")?;
    cover_from_thumbnail(thumb, is_artist)
}

// ── Duration & play-count helpers ──────────────────────────────────

pub fn parse_duration_ms(value: &str) -> Option<u64> {
    let parts: Vec<&str> = value.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    if parts.iter().any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let nums: Vec<u64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    if nums.len() != parts.len() {
        return None;
    }
    let (hours, minutes, seconds) = if nums.len() == 3 {
        (nums[0], nums[1], nums[2])
    } else {
        (0, nums[0], nums[1])
    };
    if seconds > 59 || (nums.len() == 3 && minutes > 59) {
        return None;
    }
    let total = hours * 3600 + minutes * 60 + seconds;
    (total > 0).then_some(total * 1000)
}

pub fn duration_from_runs(runs: &[&Value]) -> u64 {
    runs.iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str).and_then(parse_duration_ms))
        .next()
        .unwrap_or(0)
}

pub fn is_play_count_text(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.ends_with("plays")
        || lower.ends_with("play")
        || lower.ends_with("views")
        || lower.ends_with("view")
        || lower.contains("monthly")
        || lower.contains("subscribers")
}

// ── Track construction & mapping ───────────────────────────────────

pub fn clean_artist(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_suffix(" - Topic").unwrap_or(s).trim();
    let s = s.strip_suffix("VEVO").unwrap_or(s).trim();
    if s.is_empty() {
        "YouTube".to_string()
    } else {
        s.to_string()
    }
}

pub fn make_youtube_track(
    video_id: &str,
    title: String,
    artist: String,
    album: Option<String>,
    artwork: Option<String>,
    duration_ms: u64,
) -> Track {
    Track {
        id: format!("youtube:{video_id}"),
        title,
        artist: clean_artist(&artist),
        album,
        artwork: artwork.or_else(|| Some(video_thumbnail_url(video_id))),
        permalink: Some(format!("https://music.youtube.com/watch?v={video_id}")),
        duration_ms,
        source: Source::YouTube { video_id: video_id.to_string() },
    }
}

fn watch_video_id(value: Option<&Value>) -> Option<&str> {
    value?.get("watchEndpoint")?.get("videoId")?.as_str()
}

fn column_text<'a>(renderer: &'a Value, key: &str, inner_key: &str, idx: usize) -> Option<&'a Value> {
    renderer
        .get(key)?
        .as_array()?
        .get(idx)?
        .get(inner_key)?
        .get("text")
}

fn flex_runs<'a>(renderer: &'a Value) -> Vec<&'a Value> {
    let Some(cols) = renderer.get("flexColumns").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for col in cols {
        if let Some(txt) = col.get("musicResponsiveListItemFlexColumnRenderer").and_then(|c| c.get("text")) {
            out.extend(get_runs(txt));
        }
    }
    out
}

fn fixed_runs<'a>(renderer: &'a Value) -> Vec<&'a Value> {
    let Some(cols) = renderer.get("fixedColumns").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for col in cols {
        if let Some(txt) = col.get("musicResponsiveListItemFixedColumnRenderer").and_then(|c| c.get("text")) {
            out.extend(get_runs(txt));
        }
    }
    out
}

fn resolve_video_id<'a>(renderer: &'a Value, title_run: Option<&'a Value>) -> Option<&'a str> {
    if let Some(id) = renderer.get("playlistItemData").and_then(|d| d.get("videoId")).and_then(Value::as_str) {
        return Some(id);
    }
    let play_ep = renderer
        .get("overlay")
        .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
        .and_then(|o| o.get("content"))
        .and_then(|c| c.get("musicPlayButtonRenderer"))
        .and_then(|b| b.get("playNavigationEndpoint"));
    watch_video_id(title_run.and_then(|r| r.get("navigationEndpoint")))
        .or_else(|| watch_video_id(play_ep))
        .or_else(|| watch_video_id(renderer.get("onTap")))
        .or_else(|| watch_video_id(renderer.get("navigationEndpoint")))
}

const RESULT_TYPE_LABELS: &[&str] = &[
    "song", "video", "episode", "podcast", "single", "ep", "album", "playlist", "artist", "profile",
];

fn fallback_artists_from_runs(runs: &[&Value]) -> Vec<String> {
    let mut segments: Vec<Vec<&Value>> = vec![Vec::new()];
    for &run in runs {
        let t = run.get("text").and_then(Value::as_str).unwrap_or("");
        if t.trim() == "•" {
            segments.push(Vec::new());
        } else {
            segments.last_mut().unwrap().push(run);
        }
    }
    segments.retain(|seg| seg.iter().any(|r| r.get("text").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())));
    if segments.len() > 1 {
        let first_text: String = segments[0]
            .iter()
            .filter_map(|r| r.get("text").and_then(Value::as_str))
            .collect::<String>()
            .trim()
            .to_ascii_lowercase();
        if RESULT_TYPE_LABELS.contains(&first_text.as_str()) {
            segments.remove(0);
        }
    }
    let Some(seg) = segments.first() else {
        return Vec::new();
    };
    let joined: String = seg.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>().trim().to_string();
    if joined.is_empty() || parse_duration_ms(&joined).is_some() || is_play_count_text(&joined) {
        return Vec::new();
    }
    let mut names = Vec::new();
    for &run in seg {
        let t = run.get("text").and_then(Value::as_str).unwrap_or("").trim();
        let tl = t.to_ascii_lowercase();
        if t.is_empty() || matches!(tl.as_str(), "," | "&" | "and" | "x" | "feat." | "feat" | "ft." | "ft") {
            continue;
        }
        names.push(t.to_string());
    }
    names
}

pub fn map_innertube_track(raw: &Value, fallback_artists: &[String]) -> Option<Track> {
    let renderer = raw.get("musicResponsiveListItemRenderer").unwrap_or(raw);
    if !renderer.is_object() {
        return None;
    }
    let title_col = column_text(renderer, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", 0);
    let title = title_col.and_then(get_text).or_else(|| renderer.get("title").and_then(get_text))?;
    let title_runs = title_col.map(get_runs).unwrap_or_default();
    let video_id = resolve_video_id(renderer, title_runs.first().copied())?;

    let meta_runs = flex_runs(renderer);
    let linked = runs_to_artists(&meta_runs, false);
    let artist = if !linked.is_empty() {
        linked.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
    } else if !fallback_artists.is_empty() {
        fallback_artists.join(", ")
    } else {
        let col1_runs = column_text(renderer, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", 1)
            .map(get_runs)
            .unwrap_or_default();
        let fb = fallback_artists_from_runs(&col1_runs);
        if fb.is_empty() {
            "YouTube".to_string()
        } else {
            fb.join(", ")
        }
    };

    let album = runs_to_album(&meta_runs).map(|(_, t)| t);
    let mut all_dur_runs = meta_runs;
    all_dur_runs.extend(fixed_runs(renderer));
    let duration_ms = duration_from_runs(&all_dur_runs);
    let artwork = renderer.get("thumbnail").and_then(|t| cover_from_thumbnail(t, false));

    Some(make_youtube_track(video_id, title, artist, album, artwork, duration_ms))
}

// ── Search card & list item mappers ────────────────────────────────

fn card_endpoint<'a>(card: &'a Value, title_run: Option<&'a Value>, kind: &str, id_key: &str) -> Option<&'a Value> {
    let mut candidates: Vec<Option<&Value>> = vec![
        card.get("onTap"),
        title_run.and_then(|r| r.get("navigationEndpoint")),
        card.get("navigationEndpoint"),
        card.get("thumbnailOverlay")
            .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
            .and_then(|o| o.get("content"))
            .and_then(|c| c.get("musicPlayButtonRenderer"))
            .and_then(|b| b.get("playNavigationEndpoint")),
    ];
    if let Some(btns) = card.get("buttons").and_then(Value::as_array) {
        for btn in btns {
            if let Some(br) = btn.get("buttonRenderer") {
                candidates.push(br.get("command"));
                candidates.push(br.get("navigationEndpoint"));
            }
        }
    }
    for cand in candidates.into_iter().flatten() {
        if let Some(ep) = cand.get(kind) {
            if ep.get(id_key).and_then(Value::as_str).is_some() {
                return Some(ep);
            }
        }
    }
    None
}

fn plain_subtitle_artist(runs: &[&Value]) -> Option<String> {
    for &run in runs {
        let t = run.get("text").and_then(Value::as_str).unwrap_or("").trim();
        let tl = t.to_ascii_lowercase();
        if t.is_empty()
            || t == "•"
            || matches!(tl.as_str(), "video" | "song" | "episode")
            || is_play_count_text(t)
            || parse_duration_ms(t).is_some()
        {
            continue;
        }
        return Some(t.to_string());
    }
    None
}

pub fn map_card_shelf(raw: &Value) -> Option<SearchItem> {
    let card = raw.get("musicCardShelfRenderer").or_else(|| {
        if raw.get("title").is_some() && (raw.get("onTap").is_some() || raw.get("buttons").is_some()) {
            Some(raw)
        } else {
            None
        }
    })?;
    let title = get_text(card.get("title")?)?;
    let title_runs = get_runs(card.get("title")?);
    let title_run = title_runs.first().copied();
    let browse = card_endpoint(card, title_run, "browseEndpoint", "browseId");
    let watch = card_endpoint(card, title_run, "watchEndpoint", "videoId");
    let page_type = get_page_type(browse);
    let browse_id = browse.and_then(|b| b.get("browseId")).and_then(Value::as_str);
    let sub_runs = card.get("subtitle").map(get_runs).unwrap_or_default();
    let is_artist = page_type == Some("MUSIC_PAGE_TYPE_ARTIST");
    let artwork = card.get("thumbnail").and_then(|t| cover_from_thumbnail(t, is_artist));

    if is_artist {
        let id = browse_id?;
        let subtitle = card.get("subtitle").and_then(get_text).unwrap_or_else(|| "Artist".into());
        return Some(SearchItem::Artist(YtArtistCard { id: id.to_string(), name: title, artwork, subtitle }));
    }
    if page_type == Some("MUSIC_PAGE_TYPE_ALBUM") {
        let id = browse_id?;
        let artists = runs_to_artists(&sub_runs, true);
        let artist = if artists.is_empty() {
            plain_subtitle_artist(&sub_runs).unwrap_or_else(|| "YouTube Music".into())
        } else {
            artists.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
        };
        let year = card.get("subtitle").and_then(year_from_runs);
        return Some(SearchItem::Album(YtAlbumCard { id: id.to_string(), title, artist, year, artwork }));
    }
    if page_type == Some("MUSIC_PAGE_TYPE_PLAYLIST") {
        let id = browse_id?.trim_start_matches("VL").to_string();
        let author = sub_runs
            .iter()
            .filter_map(|r| r.get("text").and_then(Value::as_str).map(str::trim))
            .find(|s| !s.is_empty() && *s != "•" && !s.eq_ignore_ascii_case("playlist"))
            .unwrap_or("YouTube Music")
            .to_string();
        return Some(SearchItem::Playlist(RemotePlaylist {
            permalink: Some(format!("https://music.youtube.com/playlist?list={id}")),
            id,
            title,
            artist: author,
            artwork,
            track_count: 0,
        }));
    }
    if let Some(vid) = watch.and_then(|w| w.get("videoId")).and_then(Value::as_str) {
        let linked = runs_to_artists(&sub_runs, false);
        let artist = if !linked.is_empty() {
            linked.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
        } else {
            plain_subtitle_artist(&sub_runs).unwrap_or_else(|| "YouTube".into())
        };
        let album = runs_to_album(&sub_runs).map(|(_, t)| t);
        let duration_ms = duration_from_runs(&sub_runs);
        return Some(SearchItem::Track(make_youtube_track(vid, title, artist, album, artwork, duration_ms)));
    }
    None
}

fn map_list_row(raw: &Value) -> Option<SearchItem> {
    let renderer = raw.get("musicResponsiveListItemRenderer")?;
    let ep = get_browse_endpoint(renderer)?;
    let browse_id = ep.get("browseId")?.as_str()?;
    let page_type = get_page_type(Some(ep))?;
    let title = column_text(renderer, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", 0).and_then(get_text)?;
    let meta_runs = column_text(renderer, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", 1)
        .map(get_runs)
        .unwrap_or_default();

    match page_type {
        "MUSIC_PAGE_TYPE_ARTIST" => {
            let artwork = renderer.get("thumbnail").and_then(|t| cover_from_thumbnail(t, true));
            let subtitle = column_text(renderer, "flexColumns", "musicResponsiveListItemFlexColumnRenderer", 1)
                .and_then(get_text)
                .unwrap_or_else(|| "Artist".into());
            Some(SearchItem::Artist(YtArtistCard { id: browse_id.to_string(), name: title, artwork, subtitle }))
        }
        "MUSIC_PAGE_TYPE_ALBUM" => {
            let artwork = renderer.get("thumbnail").and_then(|t| cover_from_thumbnail(t, false));
            let artists = runs_to_artists(&meta_runs, true);
            let artist = if !artists.is_empty() {
                artists.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
            } else {
                plain_subtitle_artist(&meta_runs).unwrap_or_else(|| "YouTube Music".into())
            };
            let year = meta_runs.iter().find_map(|r| {
                let t = r.get("text")?.as_str()?.trim();
                (t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse::<u32>().ok()).flatten()
            });
            Some(SearchItem::Album(YtAlbumCard { id: browse_id.to_string(), title, artist, year, artwork }))
        }
        "MUSIC_PAGE_TYPE_PLAYLIST" => {
            let artwork = renderer.get("thumbnail").and_then(|t| cover_from_thumbnail(t, false));
            let id = browse_id.trim_start_matches("VL").to_string();
            let author = meta_runs
                .iter()
                .filter_map(|r| r.get("text").and_then(Value::as_str).map(str::trim))
                .find(|s| !s.is_empty() && *s != "•" && !s.eq_ignore_ascii_case("playlist") && !s.eq_ignore_ascii_case("community playlist"))
                .unwrap_or("YouTube Music")
                .to_string();
            Some(SearchItem::Playlist(RemotePlaylist {
                permalink: Some(format!("https://music.youtube.com/playlist?list={id}")),
                id,
                title,
                artist: author,
                artwork,
                track_count: 0,
            }))
        }
        _ => None,
    }
}

pub fn map_search_response(body: &Value) -> Vec<SearchItem> {
    let tabs = body
        .get("contents")
        .and_then(|c| c.get("tabbedSearchResultsRenderer"))
        .and_then(|r| r.get("tabs"))
        .and_then(Value::as_array);
    let Some(sections) = tabs
        .and_then(|t| t.first())
        .and_then(|t| t.get("tabRenderer"))
        .and_then(|t| t.get("content"))
        .and_then(|c| c.get("sectionListRenderer"))
        .and_then(|s| s.get("contents"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |item: SearchItem| {
        if seen.insert(item.dedup_key()) {
            out.push(item);
        }
    };

    for section in sections {
        if let Some(card_shelf) = section.get("musicCardShelfRenderer") {
            let mut fallback = Vec::new();
            if let Some(mapped) = map_card_shelf(section) {
                match &mapped {
                    SearchItem::Artist(a) => fallback.push(a.name.clone()),
                    SearchItem::Track(t) => fallback.push(t.artist.clone()),
                    SearchItem::Album(a) => fallback.push(a.artist.clone()),
                    SearchItem::Playlist(_) => {}
                }
                push(mapped);
            }
            if let Some(contents) = card_shelf.get("contents").and_then(Value::as_array) {
                for item in contents {
                    if let Some(m) = map_card_shelf(item)
                        .or_else(|| map_innertube_track(item, &fallback).map(SearchItem::Track))
                        .or_else(|| map_list_row(item))
                    {
                        push(m);
                    }
                }
            }
            continue;
        }
        let items = section
            .get("musicShelfRenderer")
            .and_then(|s| s.get("contents"))
            .and_then(Value::as_array)
            .or_else(|| section.get("itemSectionRenderer").and_then(|s| s.get("contents")).and_then(Value::as_array));
        if let Some(items) = items {
            for item in items {
                if let Some(m) = map_card_shelf(item)
                    .or_else(|| map_innertube_track(item, &[]).map(SearchItem::Track))
                    .or_else(|| map_list_row(item))
                {
                    push(m);
                }
            }
        }
    }
    out
}

// ── Search ranking & junk filtering ────────────────────────────

const STOP_WORDS: &[&str] = &[
    "the", "a", "an", "of", "in", "on", "to", "and", "or", "feat", "ft", "official", "audio", "video", "music", "lyrics",
];

const JUNK_PHRASES: &[&str] = &[
    "reaction", "reacts", "reacting", "first time hearing", "first time listening", "first time reacting",
    "tutorial", "how to play", "guitar lesson", "bass lesson", "drum lesson", "piano tutorial", "sheet music",
    "synthesia", "guitar tab", "bass tab", "drum tab", "drum cover", "guitar cover", "bass cover", "fingerstyle",
    "choreography", "dance cover", "dance practice", "dance video", "unboxing", "review", "podcast", "interview",
    "full episode", "1 hour loop", "10 hours", "1 hour version", "top 10", "top 20", "top 50",
    "all songs compilation", "playlist", "full album", "album stream", "greatest hits", "discography",
];

const MOD_WORDS: &[&str] = &[
    "nightcore", "slowed", "reverb", "sped up", "speed up", "bass boosted", "8d audio",
];

pub fn normalize_search_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.to_lowercase().chars() {
        let mapped = match ch {
            '!' => 'i',
            '$' => 's',
            '(' | ')' | '[' | ']' | '-' | '–' | '—' | '_' | '"' | '\'' | '?' | '.' | ',' | ':' | ';' | '/' | '\\' | '|' | '#' => ' ',
            c => c,
        };
        if mapped.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

pub fn is_junk_video(title: &str, query: &str) -> bool {
    let nt = normalize_search_text(title);
    let nq = normalize_search_text(query);
    if JUNK_PHRASES.iter().any(|p| nt.contains(p) && !nq.contains(p)) {
        return true;
    }
    let wants_mod = MOD_WORDS.iter().any(|m| nq.contains(m));
    !wants_mod && MOD_WORDS.iter().any(|m| nt.contains(m))
}

pub fn matches_query_well(query: &str, title: &str, artist: &str) -> bool {
    let nq = normalize_search_text(query);
    let tokens: Vec<&str> = nq.split(' ').filter(|w| !w.is_empty() && !STOP_WORDS.contains(w)).collect();
    if tokens.is_empty() {
        return true;
    }
    let combined = normalize_search_text(&format!("{title} {artist}"));
    let matched = tokens.iter().filter(|t| combined.contains(**t)).count();
    let threshold = if tokens.len() <= 2 {
        tokens.len()
    } else {
        (tokens.len() * 3).div_ceil(4)
    };
    matched >= threshold
}

// ── Collections (albums & playlists) & continuations ───────────────

pub fn map_browse_tracks(body: &Value, fallback_artists: &[String]) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    walk_objects(body, &mut |map| {
        if let Some(renderer) = map.get("musicResponsiveListItemRenderer") {
            if let Some(t) = map_innertube_track(renderer, fallback_artists) {
                if seen.insert(t.id.clone()) {
                    tracks.push(t);
                }
            }
            return true;
        }
        false
    });
    tracks
}

pub fn track_count_from(value: Option<&Value>) -> u64 {
    let Some(text) = value.and_then(get_text) else { return 0 };
    for part in text.split('•') {
        let lower = part.to_ascii_lowercase();
        if lower.contains("song") || lower.contains("track") {
            let digits: String = part.chars().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>() {
                return n;
            }
        }
    }
    0
}

pub fn map_album_details(id: &str, body: &Value) -> Option<(RemotePlaylist, Vec<Track>)> {
    let header = find_first(body, "musicResponsiveHeaderRenderer")?;
    let title = get_text(header.get("title")?)?;
    let artists = runs_to_artists(&header.get("straplineTextOne").map(get_runs).unwrap_or_default(), true);
    let artist_names: Vec<String> = artists.iter().map(|(_, n)| n.clone()).collect();
    let artist = if artist_names.is_empty() {
        header.get("straplineTextOne").and_then(get_text).unwrap_or_else(|| "YouTube Music".into())
    } else {
        artist_names.join(", ")
    };
    let artwork = header.get("thumbnail").and_then(|t| cover_from_thumbnail(t, false)).or_else(|| microformat_cover(body, false));
    let mut tracks = map_browse_tracks(body, &artist_names);
    for t in &mut tracks {
        if artwork.is_some() {
            t.artwork = artwork.clone();
        }
        if t.album.is_none() {
            t.album = Some(title.clone());
        }
    }
    let count = track_count_from(header.get("secondSubtitle")).max(tracks.len() as u64);
    let pl = RemotePlaylist {
        id: id.to_string(),
        title,
        artist,
        artwork,
        permalink: Some(format!("https://music.youtube.com/browse/{id}")),
        track_count: count,
    };
    Some((pl, tracks))
}

pub fn map_playlist_details(id: &str, body: &Value) -> Option<(RemotePlaylist, Vec<Track>)> {
    let header = find_first(body, "musicResponsiveHeaderRenderer")
        .or_else(|| find_first(body, "musicDetailHeaderRenderer"))
        .or_else(|| find_first(body, "musicEditablePlaylistDetailHeaderRenderer").and_then(|e| find_first(e, "musicResponsiveHeaderRenderer")));
    let title = header.and_then(|h| h.get("title")).and_then(get_text).unwrap_or_else(|| "YouTube Playlist".into());
    let artwork = header
        .and_then(|h| h.get("thumbnail"))
        .and_then(|t| cover_from_thumbnail(t, false))
        .or_else(|| microformat_cover(body, false));
    let author = header
        .and_then(|h| h.get("straplineTextOne").and_then(get_text).or_else(|| h.get("subtitle").and_then(get_text)))
        .map(|s| {
            s.split('•')
                .map(str::trim)
                .find(|p| !p.is_empty() && !p.eq_ignore_ascii_case("playlist") && !p.eq_ignore_ascii_case("chart") && !p.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or("YouTube Music")
                .to_string()
        })
        .unwrap_or_else(|| "YouTube Music".into());
    let tracks = map_browse_tracks(body, &[]);
    if header.is_none() && tracks.is_empty() {
        return None;
    }
    let clean_id = id.trim_start_matches("VL").to_string();
    let count = track_count_from(header.and_then(|h| h.get("secondSubtitle"))).max(tracks.len() as u64);
    let pl = RemotePlaylist {
        permalink: Some(format!("https://music.youtube.com/playlist?list={clean_id}")),
        id: clean_id,
        title,
        artist: author,
        artwork: artwork.or_else(|| tracks.first().and_then(|t| t.artwork.clone())),
        track_count: count,
    };
    Some((pl, tracks))
}

pub fn extract_continuation_token(body: &Value) -> Option<String> {
    let token_from_ep = |ep: Option<&Value>| -> Option<String> {
        ep?.get("continuationCommand")?.get("token")?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from)
    };
    token_from_ep(find_first(body, "continuationItemRenderer").and_then(|r| r.get("continuationEndpoint")))
        .or_else(|| find_first(body, "continuationCommand").and_then(|c| c.get("token")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from))
        .or_else(|| token_from_ep(find_first(body, "continuationEndpoint")))
        .or_else(|| find_first(body, "nextContinuationData").and_then(|c| c.get("continuation")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from))
        .or_else(|| find_first(body, "reloadContinuationData").and_then(|c| c.get("continuation")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from))
}

// ── Queue / Radio / Track details ──────────────────────────────────

pub fn get_queue_items(response: &Value) -> Vec<&Value> {
    let contents = response.get("contents");
    if let Some(sc) = contents.and_then(|c| c.get("singleColumnMusicWatchNextResultsRenderer")) {
        if let Some(tabs) = sc
            .get("tabbedRenderer")
            .and_then(|r| r.get("watchNextTabbedResultsRenderer"))
            .and_then(|r| r.get("tabs"))
            .and_then(Value::as_array)
        {
            for tab in tabs {
                if let Some(items) = tab
                    .get("tabRenderer")
                    .and_then(|t| t.get("content"))
                    .and_then(|c| c.get("musicQueueRenderer"))
                    .and_then(|q| q.get("content"))
                    .and_then(|c| c.get("playlistPanelRenderer"))
                    .and_then(|p| p.get("contents"))
                    .and_then(Value::as_array)
                {
                    if !items.is_empty() {
                        return items.iter().collect();
                    }
                }
            }
        }
        if let Some(items) = sc.get("playlistPanelRenderer").and_then(|p| p.get("contents")).and_then(Value::as_array) {
            if !items.is_empty() {
                return items.iter().collect();
            }
        }
    }
    contents
        .and_then(|c| c.get("twoColumnWatchNextResults"))
        .and_then(|t| t.get("playlist"))
        .and_then(|p| p.get("playlist"))
        .and_then(|p| p.get("contents"))
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

pub fn map_radio_track(raw: &Value) -> Option<Track> {
    let renderer = raw
        .get("playlistPanelVideoWrapperRenderer")
        .and_then(|w| w.get("primaryRenderer"))
        .and_then(|p| p.get("playlistPanelVideoRenderer"))
        .or_else(|| raw.get("playlistPanelVideoRenderer"))
        .unwrap_or(raw);
    let vid = renderer.get("videoId")?.as_str()?;
    let title = get_text(renderer.get("title")?)?;
    let byline = renderer
        .get("longBylineText")
        .or_else(|| renderer.get("shortBylineText"))
        .or_else(|| renderer.get("bylineText"));
    let runs = byline.map(get_runs).unwrap_or_default();
    let linked = runs_to_artists(&runs, false);
    let artist = if !linked.is_empty() {
        linked.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
    } else if let Some(bt) = byline.and_then(get_text) {
        bt.split('•').next().unwrap_or(&bt).trim().to_string()
    } else {
        "YouTube".to_string()
    };
    let album = runs_to_album(&runs).map(|(_, t)| t);
    let dur_text = renderer.get("lengthText").and_then(get_text).or_else(|| renderer.get("duration").and_then(get_text)).unwrap_or_default();
    let duration_ms = parse_duration_ms(&dur_text).unwrap_or(0);
    let artwork = renderer.get("thumbnail").and_then(|t| cover_from_thumbnail(t, false));
    Some(make_youtube_track(vid, title, artist, album, artwork, duration_ms))
}

// ── Artist details & discography ───────────────────────────────────

fn map_two_row_album(raw: &Value) -> Option<YtAlbumCard> {
    let item = raw.get("musicTwoRowItemRenderer")?;
    let title = get_text(item.get("title")?)?;
    let title_runs = get_runs(item.get("title")?);
    let ep = title_runs
        .first()
        .and_then(|r| get_browse_endpoint(r))
        .or_else(|| get_browse_endpoint(item))?;
    if get_page_type(Some(ep)) != Some("MUSIC_PAGE_TYPE_ALBUM") {
        return None;
    }
    let id = ep.get("browseId")?.as_str()?.to_string();
    let sub_runs = item.get("subtitle").map(get_runs).unwrap_or_default();
    let artists = runs_to_artists(&sub_runs, false);
    let artist = if !artists.is_empty() {
        artists.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
    } else {
        item.get("subtitle")
            .and_then(get_text)
            .map(|s| {
                s.split('•')
                    .map(str::trim)
                    .find(|p| !p.is_empty() && !matches!(p.to_ascii_lowercase().as_str(), "album" | "single" | "ep") && !p.chars().all(|c| c.is_ascii_digit()))
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default()
    };
    let year = item.get("subtitle").and_then(year_from_runs);
    let artwork = item.get("thumbnailRenderer").and_then(|t| cover_from_thumbnail(t, false));
    Some(YtAlbumCard { id, title, artist, year, artwork })
}

pub fn map_artist_details(id: &str, body: &Value) -> Option<YtArtistDetails> {
    let header = find_first(body, "musicImmersiveHeaderRenderer")
        .or_else(|| find_first(body, "musicVisualHeaderRenderer"))
        .or_else(|| find_first(body, "musicHeaderRenderer"))
        .or_else(|| find_first(body, "musicResponsiveHeaderRenderer"))?;
    let name = get_text(header.get("title")?)?;
    let artwork = microformat_cover(body, true).or_else(|| header.get("thumbnail").and_then(|t| cover_from_thumbnail(t, true)));
    let monthly_listeners = header
        .get("monthlyListenerCount")
        .and_then(get_text)
        .or_else(|| {
            header
                .get("subscriptionButton")
                .and_then(|b| b.get("subscribeButtonRenderer"))
                .and_then(|b| b.get("subscriberCountText"))
                .and_then(get_text)
                .map(|s| format!("{s} subscribers"))
        });
    let tracks = map_browse_tracks(body, std::slice::from_ref(&name));

    let mut albums = Vec::new();
    let mut singles = Vec::new();
    let mut seen = HashSet::new();
    walk_objects(body, &mut |map| {
        let Some(car) = map.get("musicCarouselShelfRenderer") else { return false };
        let title = car
            .get("header")
            .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"))
            .and_then(|h| h.get("title"))
            .and_then(get_text)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let target = if title == "albums" {
            &mut albums
        } else if title.contains("single") || title.contains("ep") {
            &mut singles
        } else {
            return true;
        };
        if let Some(items) = car.get("contents").and_then(Value::as_array) {
            for item in items {
                if let Some(mut rel) = map_two_row_album(item) {
                    if rel.artist.is_empty() {
                        rel.artist = name.clone();
                    }
                    if seen.insert(rel.id.clone()) {
                        target.push(rel);
                    }
                }
            }
        }
        true
    });

    Some(YtArtistDetails {
        id: id.to_string(),
        name,
        artwork,
        monthly_listeners,
        tracks,
        albums,
        singles,
    })
}

pub fn get_artist_top_songs_browse(body: &Value) -> Option<(String, Option<String>)> {
    let mut found = None;
    walk_objects(body, &mut |map| {
        if found.is_some() {
            return true;
        }
        let Some(shelf) = map.get("musicShelfRenderer") else { return false };
        let ep = shelf
            .get("title")
            .map(get_runs)
            .and_then(|r| r.first().copied())
            .and_then(get_browse_endpoint)
            .or_else(|| shelf.get("bottomEndpoint").and_then(|e| e.get("browseEndpoint")));
        if let Some(bid) = ep.and_then(|e| e.get("browseId")).and_then(Value::as_str) {
            let params = ep.and_then(|e| e.get("params")).and_then(Value::as_str).map(String::from);
            found = Some((bid.to_string(), params));
            return true;
        }
        false
    });
    found
}

pub fn map_channel_uploads(body: &Value, artist: &str) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    walk_objects(body, &mut |map| {
        let Some(lockup) = map.get("lockupViewModel") else { return false };
        if lockup.get("contentType").and_then(Value::as_str) != Some("LOCKUP_CONTENT_TYPE_VIDEO") {
            return true;
        }
        let Some(id) = lockup.get("contentId").and_then(Value::as_str) else { return true };
        let Some(title) = lockup
            .get("metadata")
            .and_then(|m| m.get("lockupMetadataViewModel"))
            .and_then(|m| m.get("title"))
            .and_then(|t| t.get("content"))
            .and_then(Value::as_str)
        else {
            return true;
        };
        if !seen.insert(id.to_string()) {
            return true;
        }
        let mut dur = 0u64;
        if let Some(ci) = lockup.get("contentImage") {
            walk_objects(ci, &mut |m| {
                if let Some(text) = m.get("thumbnailBadgeViewModel").and_then(|b| b.get("text")).and_then(Value::as_str) {
                    if let Some(ms) = parse_duration_ms(text) {
                        dur = ms;
                        return true;
                    }
                }
                false
            });
        }
        tracks.push(make_youtube_track(id, title.to_string(), artist.to_string(), None, None, dur));
        true
    });
    tracks
}

// ── Explore & Charts shelves ───────────────────────────────────────

fn map_two_row_track(raw: &Value) -> Option<Track> {
    let item = raw.get("musicTwoRowItemRenderer")?;
    let title = get_text(item.get("title")?)?;
    let vid = watch_video_id(item.get("navigationEndpoint"))
        .or_else(|| {
            item.get("thumbnailOverlay")
                .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
                .and_then(|o| o.get("content"))
                .and_then(|c| c.get("musicPlayButtonRenderer"))
                .and_then(|b| b.get("playNavigationEndpoint"))
                .and_then(|e| e.get("watchEndpoint"))
                .and_then(|w| w.get("videoId"))
                .and_then(Value::as_str)
        })?;
    let sub_runs = item.get("subtitle").map(get_runs).unwrap_or_default();
    let linked = runs_to_artists(&sub_runs, false);
    let artist = if !linked.is_empty() {
        linked.into_iter().map(|(_, n)| n).collect::<Vec<_>>().join(", ")
    } else {
        plain_subtitle_artist(&sub_runs).unwrap_or_else(|| "YouTube Music".into())
    };
    let artwork = item.get("thumbnailRenderer").and_then(|t| cover_from_thumbnail(t, false));
    Some(make_youtube_track(vid, title, artist, None, artwork, 0))
}

fn map_two_row_playlist(raw: &Value) -> Option<RemotePlaylist> {
    let item = raw.get("musicTwoRowItemRenderer")?;
    let title = get_text(item.get("title")?)?;
    let ep = get_browse_endpoint(item)?;
    let bid = ep.get("browseId")?.as_str()?;
    let pt = get_page_type(Some(ep));
    if pt == Some("MUSIC_PAGE_TYPE_ALBUM") || pt == Some("MUSIC_PAGE_TYPE_ARTIST") {
        return None;
    }
    let id = bid.trim_start_matches("VL").to_string();
    let artist = item
        .get("subtitle")
        .and_then(get_text)
        .map(|s| {
            s.split('•')
                .map(str::trim)
                .find(|p| !p.is_empty() && !p.eq_ignore_ascii_case("chart") && !p.eq_ignore_ascii_case("playlist"))
                .unwrap_or("YouTube Music")
                .to_string()
        })
        .unwrap_or_else(|| "YouTube Music".into());
    let artwork = item.get("thumbnailRenderer").and_then(|t| cover_from_thumbnail(t, false));
    Some(RemotePlaylist {
        permalink: Some(format!("https://music.youtube.com/playlist?list={id}")),
        id,
        title,
        artist,
        artwork,
        track_count: 0,
    })
}

pub fn map_explore_shelves(body: &Value) -> (Vec<Track>, Vec<YtAlbumCard>, Vec<RemotePlaylist>) {
    let mut tracks = Vec::new();
    let mut albums = Vec::new();
    let mut playlists = Vec::new();
    let mut seen_t = HashSet::new();
    let mut seen_a = HashSet::new();
    let mut seen_p = HashSet::new();

    walk_objects(body, &mut |map| {
        let Some(car) = map.get("musicCarouselShelfRenderer") else { return false };
        let Some(items) = car.get("contents").and_then(Value::as_array) else { return true };
        for item in items {
            if let Some(t) = map_innertube_track(item, &[]).or_else(|| map_two_row_track(item)) {
                if seen_t.insert(t.id.clone()) {
                    tracks.push(t);
                }
            } else if let Some(a) = map_two_row_album(item) {
                if seen_a.insert(a.id.clone()) {
                    albums.push(a);
                }
            } else if let Some(p) = map_two_row_playlist(item) {
                if seen_p.insert(p.id.clone()) {
                    playlists.push(p);
                }
            }
        }
        true
    });

    (tracks, albums, playlists)
}

// ── TV Browse Tiles (Account Playlists & Liked Music) ──────────────

pub struct TvTile {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub artwork: Option<String>,
    pub duration_ms: u64,
}

pub fn parse_tv_tiles(body: &Value, want_kind: &str) -> Vec<TvTile> {
    let mut out = Vec::new();
    for raw in collect_by_key(body, "tileRenderer") {
        let kind = match raw.get("contentType").and_then(Value::as_str) {
            Some("TILE_CONTENT_TYPE_PLAYLIST") => "playlist",
            Some("TILE_CONTENT_TYPE_VIDEO") => "video",
            _ => continue,
        };
        if kind != want_kind {
            continue;
        }
        let id = if kind == "playlist" {
            raw.get("onSelectCommand")
                .and_then(|c| c.get("browseEndpoint"))
                .and_then(|b| b.get("browseId"))
                .and_then(Value::as_str)
                .map(|s| s.trim_start_matches("VL").to_string())
                .or_else(|| raw.get("contentId").and_then(Value::as_str).map(String::from))
        } else {
            raw.get("contentId").and_then(Value::as_str).map(String::from)
        };
        let Some(id) = id.filter(|s| !s.is_empty()) else { continue };
        let meta = raw.get("metadata").and_then(|m| m.get("tileMetadataRenderer"));
        let header = raw.get("header").and_then(|h| h.get("tileHeaderRenderer"));
        let track_header = raw.get("header").and_then(|h| h.get("trackTileHeaderRenderer"));
        let title = meta
            .and_then(|m| m.get("title"))
            .and_then(get_text)
            .or_else(|| track_header.and_then(|h| h.get("title")).and_then(get_text));
        let Some(title) = title else { continue };
        let subtitle = meta
            .and_then(|m| m.get("lines"))
            .and_then(Value::as_array)
            .and_then(|ls| ls.first())
            .and_then(|l| l.get("lineRenderer"))
            .and_then(|l| l.get("items"))
            .and_then(Value::as_array)
            .and_then(|is| is.first())
            .and_then(|i| i.get("lineItemRenderer"))
            .and_then(|i| i.get("text"))
            .and_then(get_text)
            .or_else(|| {
                raw.get("onLongPressCommand")
                    .and_then(|c| c.get("showMenuCommand"))
                    .and_then(|m| m.get("subtitle"))
                    .and_then(get_text)
            });
        let artwork = header
            .or(track_header)
            .and_then(|h| h.get("thumbnail"))
            .and_then(|t| cover_from_thumbnail(t, false));
        let dur_text = header
            .and_then(|h| h.get("thumbnailOverlays"))
            .and_then(|o| find_first(o, "thumbnailOverlayTimeStatusRenderer"))
            .and_then(|r| r.get("text"))
            .and_then(get_text)
            .or_else(|| track_header.and_then(|h| h.get("duration")).and_then(get_text));
        let duration_ms = dur_text.as_deref().and_then(parse_duration_ms).unwrap_or(0);
        out.push(TvTile { id, title, subtitle, artwork, duration_ms });
    }
    out
}

pub fn parse_account_name(body: &Value) -> Option<String> {
    let items = collect_by_key(body, "accountItem");
    let selected = items
        .iter()
        .find(|it| it.get("isSelected").and_then(Value::as_bool) == Some(true))
        .or_else(|| items.first())?;
    selected.get("accountName").and_then(get_text)
}

// ── YouTube URL detection & parsing ────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YtLinkTarget {
    Video(String),
    Playlist(String),
}

fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let q = url.split_once('?')?.1.split('#').next()?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key && !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

pub fn is_valid_video_id(s: &str) -> bool {
    s.len() == 11 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse_youtube_url(raw: &str) -> Option<YtLinkTarget> {
    let s = raw.trim();
    if !(s.starts_with("http://") || s.starts_with("https://")) {
        return None;
    }
    let after_scheme = s.split_once("://")?.1;
    let host_port = after_scheme.split('/').next()?;
    let host = host_port.split(':').next()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let is_yt = matches!(host, "youtube.com" | "music.youtube.com" | "m.youtube.com" | "youtu.be");
    if !is_yt {
        return None;
    }
    let path = after_scheme.find('/').map(|i| &after_scheme[i..]).unwrap_or("/");
    let path_only = path.split('?').next().unwrap_or(path);

    // Explicit playlist page takes precedence over video.
    if path_only.starts_with("/playlist") {
        if let Some(list) = query_param(s, "list") {
            return Some(YtLinkTarget::Playlist(list.trim_start_matches("VL").to_string()));
        }
    }
    if host == "youtu.be" {
        let seg = path_only.trim_start_matches('/').split('/').next().unwrap_or("");
        if is_valid_video_id(seg) {
            return Some(YtLinkTarget::Video(seg.to_string()));
        }
    }
    if let Some(v) = query_param(s, "v") {
        if is_valid_video_id(v) {
            return Some(YtLinkTarget::Video(v.to_string()));
        }
    }
    let segs: Vec<&str> = path_only.split('/').collect();
    for (i, seg) in segs.iter().enumerate() {
        if matches!(*seg, "v" | "embed" | "shorts") {
            if let Some(cand) = segs.get(i + 1) {
                if is_valid_video_id(cand) {
                    return Some(YtLinkTarget::Video((*cand).to_string()));
                }
            }
        }
    }
    if let Some(list) = query_param(s, "list") {
        return Some(YtLinkTarget::Playlist(list.trim_start_matches("VL").to_string()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations_and_urls() {
        assert_eq!(parse_duration_ms("3:45"), Some(225_000));
        assert_eq!(parse_duration_ms("1:02:03"), Some(3_723_000));
        assert_eq!(parse_duration_ms("3:99"), None);
        assert_eq!(
            parse_youtube_url("https://music.youtube.com/watch?v=5NV6Rdv1a3I&si=abc"),
            Some(YtLinkTarget::Video("5NV6Rdv1a3I".into()))
        );
        assert_eq!(
            parse_youtube_url("https://youtu.be/5NV6Rdv1a3I?t=12"),
            Some(YtLinkTarget::Video("5NV6Rdv1a3I".into()))
        );
        assert_eq!(
            parse_youtube_url("https://www.youtube.com/playlist?list=PL123456"),
            Some(YtLinkTarget::Playlist("PL123456".into()))
        );
        assert_eq!(parse_youtube_url("daft punk get lucky"), None);
    }

    #[test]
    fn ranking_filters_junk_unless_requested() {
        assert!(is_junk_video("Get Lucky (Slowed + Reverb)", "Daft Punk Get Lucky"));
        assert!(!is_junk_video("Get Lucky (Slowed + Reverb)", "Get Lucky slowed reverb"));
        assert!(is_junk_video("Guitar Cover - Get Lucky", "Daft Punk Get Lucky"));
        assert!(matches_query_well("daft punk get lucky", "Get Lucky (feat. Pharrell Williams)", "Daft Punk"));
        assert!(!matches_query_well("daft punk get lucky", "Something Else Completely", "Other"));
    }

    #[test]
    fn normalizes_square_artwork() {
        assert_eq!(
            to_square_artwork_url("https://lh3.googleusercontent.com/abc=w60-h60-l90-rj", 512),
            "https://lh3.googleusercontent.com/abc=w512-h512-l90-rj"
        );
        assert_eq!(
            to_square_artwork_url("https://i.ytimg.com/vi/5NV6Rdv1a3I/hqdefault.jpg", 512),
            "https://i.ytimg.com/vi/5NV6Rdv1a3I/hqdefault.jpg"
        );
    }
}
