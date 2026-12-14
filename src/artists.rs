//! Artists: a song's artist line split into names ("A, B", "A feat. B"),
//! the main artist for the statistics (looked up on lrclib.net, else the
//! first name), and an artist's page: every song by or with them.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::library::Track;

/// An artist line in pieces: the names (true) and what's between them
/// (false), in order, so it can be drawn as it is with each name a link.
/// "Kanye West, JAY-Z" and "A feat. B" have two names each. "&" stays
/// (bands: "Simon & Garfunkel"), and so does ", The" ("Tyler, The Creator").
pub fn spans(artist: &str) -> Vec<(String, bool)> {
    let lower = artist.to_lowercase();
    // Where each name ends: (start of the separator, its length).
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for sep in [", ", "; ", " feat. ", " feat ", " ft. ", " ft ", " featuring ", " with ", " x ", " / "] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(sep).map(|i| i + from) {
            let keep = sep == ", " && lower[i + sep.len()..].starts_with("the ");
            if !keep && i > 0 {
                cuts.push((i, sep.len()));
            }
            from = i + sep.len();
        }
    }
    cuts.sort();
    let mut out = Vec::new();
    let mut start = 0;
    for (i, len) in cuts {
        if i < start {
            continue;
        }
        out.push((artist[start..i].to_string(), true));
        out.push((artist[i..i + len].to_string(), false));
        start = i + len;
    }
    out.push((artist[start..].to_string(), true));
    out
}

/// The names in an artist line (see `spans`).
pub fn names(artist: &str) -> Vec<String> {
    let mut out: Vec<String> = spans(artist).into_iter().filter(|(_, name)| *name).map(|(n, _)| n.trim().to_string()).filter(|n| !n.is_empty()).collect();
    if out.is_empty() {
        out.push(artist.trim().to_string());
    }
    out
}

/// The first name in an artist line.
pub fn first(artist: &str) -> String {
    names(artist).into_iter().next().unwrap_or_default()
}

/// Is `name` one of the song's artists (or featured in its title)?
pub fn features(t: &Track, name: &str) -> bool {
    let n = name.trim().to_lowercase();
    if n.is_empty() {
        return false;
    }
    if names(&t.artist).iter().any(|a| a.to_lowercase() == n) {
        return true;
    }
    // "Song (feat. Name)", "Song - Name & Other": a feature named in the title.
    let title = t.title.to_lowercase();
    ["feat", "ft.", "with "].iter().any(|m| title.contains(m)) && title.contains(&n)
}

/// The main artist of each song (by its artist line and title), looked up on
/// lrclib.net in the background for songs that name more than one artist.
pub struct MainArtists {
    found: Arc<Mutex<HashMap<String, String>>>,
    asked: Mutex<HashSet<String>>,
    tx: Option<Sender<(String, String, String)>>,
    changed: Arc<AtomicU64>,
}

fn key(t: &Track) -> String {
    format!("{}\u{1f}{}", t.artist.to_lowercase(), t.title.to_lowercase())
}

fn file() -> std::path::PathBuf {
    crate::library::data_dir().join("artists.json")
}

/// The title without "(feat. …)", "[Remaster]", " - Live" and the like.
fn plain_title(title: &str) -> String {
    let t = title.split(['(', '[']).next().unwrap_or(title);
    t.split(" - ").next().unwrap_or(t).trim().to_string()
}

/// lrclib.net's artist for the song (None: not found; Err: offline).
fn lrclib_artist(artist: &str, title: &str) -> Result<Option<String>, ()> {
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let url = format!("https://lrclib.net/api/search?track_name={}&artist_name={}", enc(&plain_title(title)), enc(&first(artist)));
    let ua = concat!("Starlite v", env!("CARGO_PKG_VERSION"));
    let v: serde_json::Value = match ureq::get(&url).timeout(Duration::from_secs(8)).set("User-Agent", ua).call() {
        Ok(r) => r.into_json().map_err(|_| ())?,
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(_) => return Err(()),
    };
    let want = first(artist).to_lowercase();
    Ok(v.as_array().and_then(|hits| {
        hits.iter()
            .filter_map(|h| h["artistName"].as_str())
            // Only a record of this artist's song (lrclib's search is fuzzy).
            .find(|a| a.to_lowercase().contains(&want) || want.contains(&first(a).to_lowercase()))
            .map(first)
    }))
}

impl MainArtists {
    pub fn load() -> MainArtists {
        let found: HashMap<String, String> = std::fs::read_to_string(file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let found = Arc::new(Mutex::new(found));
        let changed = Arc::new(AtomicU64::new(0));
        let (tx, rx) = channel::<(String, String, String)>();
        let (f, c) = (found.clone(), changed.clone());
        std::thread::Builder::new()
            .name("artists".into())
            .spawn(move || {
                for (k, artist, title) in rx {
                    let main = match lrclib_artist(&artist, &title) {
                        Ok(Some(a)) => a,
                        Ok(None) => first(&artist),
                        // Offline: the first name for now, asked again next time.
                        Err(()) => continue,
                    };
                    let snapshot = {
                        let mut m = f.lock().unwrap();
                        m.insert(k, main);
                        serde_json::to_string(&*m).ok()
                    };
                    if let Some(s) = snapshot {
                        let _ = std::fs::write(file(), s);
                    }
                    c.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(300));
                }
            })
            .ok();
        MainArtists { found, asked: Mutex::new(HashSet::new()), tx: Some(tx), changed }
    }

    /// Without looking anything up (tests): always the first name.
    #[cfg(test)]
    pub fn offline() -> MainArtists {
        MainArtists { found: Arc::default(), asked: Mutex::new(HashSet::new()), tx: None, changed: Arc::default() }
    }

    /// Goes up whenever a lookup finished (the statistics change).
    pub fn changed(&self) -> u64 {
        self.changed.load(Ordering::Relaxed)
    }

    /// The song's main artist: as found on lrclib.net, else the first name
    /// (and it's looked up for next time).
    pub fn main(&self, t: &Track) -> String {
        if names(&t.artist).len() < 2 {
            return t.artist.trim().to_string();
        }
        let k = key(t);
        if let Some(a) = self.found.lock().unwrap().get(&k) {
            return a.clone();
        }
        if let Some(tx) = &self.tx {
            if self.asked.lock().unwrap().insert(k.clone()) {
                let _ = tx.send((k, t.artist.clone(), t.title.clone()));
            }
        }
        first(&t.artist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artist_lines_split_into_names() {
        assert_eq!(names("Kanye West, JAY-Z"), ["Kanye West", "JAY-Z"]);
        assert_eq!(names("Rhymefest feat. Kanye West & Mikkey Halsted"), ["Rhymefest", "Kanye West & Mikkey Halsted"]);
        assert_eq!(names("Tyler, The Creator"), ["Tyler, The Creator"]);
        assert_eq!(names("Simon & Garfunkel"), ["Simon & Garfunkel"]);
        assert_eq!(names("A ft. B, C"), ["A", "B", "C"]);
        assert_eq!(first("Kid Cudi feat. Kanye West"), "Kid Cudi");
        assert_eq!(plain_title("Good Ass Job (ft. Kanye West) - Remastered"), "Good Ass Job");
    }

    #[test]
    fn features_count_as_the_artist() {
        let t = |artist: &str, title: &str| Track { id: "x".into(), title: title.into(), artist: artist.into(), album: None, artwork: None, permalink: None, duration_ms: 0, source: crate::library::Source::File { path: "x".into() } };
        assert!(features(&t("Kanye West, JAY-Z", "Otis"), "jay-z"));
        assert!(features(&t("Rhymefest", "Brand New (feat. Kanye West)"), "Kanye West"));
        assert!(!features(&t("Kanye West", "Stronger"), "Kid Cudi"));
        assert!(!features(&t("Kanye West", "Kanye West Interview"), "JAY-Z"));
    }
}

/// An artist's page: their songs (and the ones they're on) from your music,
/// and from your servers once those have answered.
pub struct ArtistPage {
    pub name: String,
    pub local: Vec<Track>,
    /// The servers' songs (None: still looking).
    pub server: Arc<Mutex<Option<Result<Vec<Track>, String>>>>,
}

impl ArtistPage {
    /// Everything found so far, each song once (by name and artist).
    pub fn tracks(&self) -> (Vec<Track>, bool) {
        let server = self.server.lock().unwrap().clone();
        let loading = server.is_none();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        // Server songs first: they always play.
        for t in server.and_then(|r| r.ok()).unwrap_or_default().iter().chain(self.local.iter()) {
            if seen.insert((t.title.trim().to_lowercase(), t.artist.trim().to_lowercase())) {
                out.push(t.clone());
            }
        }
        (out, loading)
    }
}

impl crate::app::Starlite {
    /// Opens an artist's page: what's in your music right away, your servers'
    /// songs as they come in.
    pub fn open_artist(&mut self, ctx: &egui::Context, name: &str) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.sound.click();
        let mut local: Vec<Track> = Vec::new();
        let mut known: Vec<Track> = self.lib.downloaded.clone();
        known.extend(self.lib.playlists.iter().flat_map(|p| p.tracks.iter().cloned()));
        known.extend(self.stats.songs());
        known.extend(self.explore.charts.iter().cloned());
        if let Some(Ok(t)) = self.remote.as_ref().and_then(|r| r.tracks.as_ref()) {
            known.extend(t.iter().cloned());
        }
        for t in known {
            if features(&t, &name) {
                local.push(t);
            }
        }
        let server: Arc<Mutex<Option<Result<Vec<Track>, String>>>> = Arc::default();
        let servers: Vec<crate::stream::Server> = [crate::stream::Server::Navidrome, crate::stream::Server::Jellyfin].into_iter().filter(|s| self.server_connected(*s).is_some()).collect();
        let yt_on = self.yt.enabled();
        if servers.is_empty() && !yt_on {
            *server.lock().unwrap() = Some(Ok(Vec::new()));
        } else {
            let (nd, jf, yt, out, ctx, n) = (self.nd.clone(), self.jf.clone(), self.yt.clone(), server.clone(), ctx.clone(), name.clone());
            std::thread::spawn(move || {
                let mut found = Vec::new();
                let mut error = None;
                for s in servers {
                    let r = match s {
                        crate::stream::Server::Navidrome => nd.search_songs(&n),
                        crate::stream::Server::Jellyfin => jf.search_songs(&n),
                    };
                    match r {
                        Ok(list) => found.extend(list.into_iter().filter(|t| features(t, &n))),
                        Err(e) => error = Some(e),
                    }
                }
                if yt_on {
                    if let Ok(sr) = yt.search(&n, crate::ytmusic::SearchFilter::Songs) {
                        found.extend(sr.tracks.into_iter().filter(|t| features(t, &n)));
                    }
                }
                *out.lock().unwrap() = Some(match error {
                    Some(e) if found.is_empty() => Err(e),
                    _ => Ok(found),
                });
                ctx.request_repaint();
            });
        }
        self.artist = Some(ArtistPage { name: name.clone(), local, server });
        self.fullscreen = false;
        self.view = crate::app::View::Artist(name);
    }
}
