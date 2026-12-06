//! Listening statistics (stats.json): how long each song was really heard,
//! per day, and how often it was played (a play counts once 30 seconds of it
//! were heard, or half of a shorter song). Only kept on this computer.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use chrono::{Datelike, Local, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::library::Track;

#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug, PartialEq)]
struct Day {
    secs: f64,
    plays: u32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Per day ("2026-12-05"), per song id.
    days: BTreeMap<String, HashMap<String, Day>>,
    /// The songs, to show and play them again.
    songs: HashMap<String, Track>,
    /// Song ids, last played first.
    recent: Vec<String>,
}

/// The period the Hub shows.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum Range {
    #[default]
    Week,
    Month,
    Year,
    All,
}

impl Range {
    pub const ALL: [Range; 4] = [Range::Week, Range::Month, Range::Year, Range::All];
    pub fn label(self) -> &'static str {
        match self {
            Range::Week => "Week",
            Range::Month => "Month",
            Range::Year => "Year",
            Range::All => "All time",
        }
    }
    /// The first day in it (None: everything).
    fn from(self, today: NaiveDate) -> Option<NaiveDate> {
        match self {
            Range::Week => today.checked_sub_days(chrono::Days::new(6)),
            Range::Month => today.checked_sub_days(chrono::Days::new(29)),
            Range::Year => today.checked_sub_days(chrono::Days::new(364)),
            Range::All => None,
        }
    }
}

/// What the Hub shows for a period.
#[derive(Clone, Default)]
pub struct Summary {
    pub secs: f64,
    pub plays: u32,
    /// (song, seconds heard, plays), most played first.
    pub songs: Vec<(Track, f64, u32)>,
    /// (artist, seconds heard, plays), most heard first.
    pub artists: Vec<(String, f64, u32)>,
    pub song_count: usize,
    pub artist_count: usize,
    /// The bars: (label, seconds), oldest first; the last one is now.
    pub bars: Vec<(String, f64)>,
    /// Days in a row with music, up to today (or yesterday).
    pub streak: u32,
    /// From Last.fm: counts are scrobbles (no listening time, no streak).
    pub from_lastfm: bool,
}

/// The song playing now, as it's being counted.
struct Current {
    key: (String, u64),
    heard: f64,
    last_pos: f64,
    counted: bool,
}

pub struct Stats {
    saved: Saved,
    current: Option<Current>,
    last_frame: Instant,
    dirty: bool,
    last_save: Instant,
    /// Goes up whenever the numbers change (the Hub redraws its summary).
    version: u64,
    /// Each song's main artist ("A feat. B" counts for A).
    pub artists: crate::artists::MainArtists,
}

fn file() -> std::path::PathBuf {
    crate::library::data_dir().join("stats.json")
}

fn day_key(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

impl Stats {
    pub fn load() -> Stats {
        let saved = std::fs::read_to_string(file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Stats { saved, current: None, last_frame: Instant::now(), dirty: false, last_save: Instant::now(), version: 1, artists: crate::artists::MainArtists::load() }
    }

    /// Goes up whenever the numbers change (also when a main artist was found).
    pub fn version(&self) -> u64 {
        self.version + self.artists.changed()
    }

    /// Every song counted (to find an artist's songs).
    pub fn songs(&self) -> Vec<Track> {
        self.saved.songs.values().cloned().collect()
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.last_save = Instant::now();
        let f = file();
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_string(&self.saved) {
            let tmp = f.with_extension("json.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &f);
            }
        }
    }

    /// Called every frame with what's playing: counts what's really heard
    /// (playback moving forward at about the clock's pace; a jump on the
    /// seek bar isn't listening).
    pub fn update(&mut self, track: Option<&Track>, serial: u64, playing: bool, pos: f64, dur: f64) {
        let wall = self.last_frame.elapsed().as_secs_f64();
        self.last_frame = Instant::now();
        let Some(t) = track else {
            self.current = None;
            return;
        };
        let key = (t.id.clone(), serial);
        if self.current.as_ref().map(|c| &c.key) != Some(&key) {
            self.current = Some(Current { key, heard: 0.0, last_pos: pos, counted: false });
        }
        let c = self.current.as_mut().unwrap();
        let moved = pos - c.last_pos;
        c.last_pos = pos;
        if !playing || moved <= 0.0 || moved > wall * 2.2 + 1.5 {
            if self.dirty && self.last_save.elapsed().as_secs() >= 20 {
                self.save();
            }
            return;
        }
        c.heard += moved;
        let need = if dur > 1.0 { (dur * 0.5).min(30.0) } else { 30.0 };
        let new_play = !c.counted && c.heard >= need;
        if new_play {
            c.counted = true;
        }
        let day = self.saved.days.entry(day_key(Local::now().date_naive())).or_default();
        let e = day.entry(t.id.clone()).or_default();
        e.secs += moved;
        if new_play {
            e.plays += 1;
            self.saved.recent.retain(|id| id != &t.id);
            self.saved.recent.insert(0, t.id.clone());
            self.saved.recent.truncate(40);
        }
        // The song as it is now (a fresh cover, a length the list didn't know).
        let mut keep = t.clone();
        if keep.duration_ms == 0 && dur >= 1.0 {
            keep.duration_ms = (dur * 1000.0) as u64;
        }
        self.saved.songs.insert(t.id.clone(), keep);
        self.dirty = true;
        self.version += 1;
        if self.last_save.elapsed().as_secs() >= 20 {
            self.save();
        }
    }

    /// Songs played lately, last first.
    pub fn recent(&self, n: usize) -> Vec<Track> {
        self.saved.recent.iter().filter_map(|id| self.saved.songs.get(id).cloned()).take(n).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.saved.days.values().all(|d| d.is_empty())
    }

    pub fn summary(&self, range: Range) -> Summary {
        self.summary_on(range, Local::now().date_naive())
    }

    fn summary_on(&self, range: Range, today: NaiveDate) -> Summary {
        let from = range.from(today).map(day_key);
        let mut per_song: HashMap<&str, Day> = HashMap::new();
        let mut per_artist: HashMap<String, Day> = HashMap::new();
        let mut s = Summary::default();
        for (d, songs) in &self.saved.days {
            if from.as_ref().is_some_and(|f| d < f) {
                continue;
            }
            for (id, v) in songs {
                s.secs += v.secs;
                s.plays += v.plays;
                let e = per_song.entry(id).or_default();
                e.secs += v.secs;
                e.plays += v.plays;
                if let Some(t) = self.saved.songs.get(id) {
                    let a = per_artist.entry(self.artists.main(t)).or_default();
                    a.secs += v.secs;
                    a.plays += v.plays;
                }
            }
        }
        s.song_count = per_song.values().filter(|v| v.secs >= 1.0).count();
        s.artist_count = per_artist.values().filter(|v| v.secs >= 1.0).count();
        let mut songs: Vec<(Track, f64, u32)> = per_song.into_iter().filter_map(|(id, v)| self.saved.songs.get(id).map(|t| (t.clone(), v.secs, v.plays))).filter(|(_, secs, _)| *secs >= 1.0).collect();
        songs.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.total_cmp(&a.1)).then(a.0.title.cmp(&b.0.title)));
        songs.truncate(20);
        s.songs = songs;
        let mut artists: Vec<(String, f64, u32)> = per_artist.into_iter().filter(|(a, v)| !a.is_empty() && v.secs >= 1.0).map(|(a, v)| (a, v.secs, v.plays)).collect();
        artists.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        artists.truncate(10);
        s.artists = artists;
        s.bars = self.bars(range, today);
        s.streak = self.streak(today);
        s
    }

    fn day_secs(&self, d: NaiveDate) -> f64 {
        self.saved.days.get(&day_key(d)).map(|m| m.values().map(|v| v.secs).sum()).unwrap_or(0.0)
    }

    /// Week: 7 days; Month: 30 days; Year: 12 months; All time: every month
    /// since the first one with music (at least 6).
    fn bars(&self, range: Range, today: NaiveDate) -> Vec<(String, f64)> {
        let days = |n: u64| -> Vec<(String, f64)> {
            (0..n)
                .rev()
                .filter_map(|back| today.checked_sub_days(chrono::Days::new(back)))
                .map(|d| {
                    let label = if n <= 7 { d.format("%a").to_string() } else { d.day().to_string() };
                    (label, self.day_secs(d))
                })
                .collect()
        };
        let months = |n: u32| -> Vec<(String, f64)> {
            let mut out = Vec::new();
            for back in (0..n).rev() {
                let total = today.year() * 12 + today.month0() as i32 - back as i32;
                let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
                let prefix = format!("{y:04}-{m:02}-");
                let secs: f64 = self.saved.days.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)).map(|(_, v)| v.values().map(|x| x.secs).sum::<f64>()).sum();
                let label = NaiveDate::from_ymd_opt(y, m, 1).map(|d| d.format("%b").to_string()).unwrap_or_default();
                out.push((label, secs));
            }
            out
        };
        match range {
            Range::Week => days(7),
            Range::Month => days(30),
            Range::Year => months(12),
            Range::All => {
                let first = self.saved.days.iter().find(|(_, v)| !v.is_empty()).and_then(|(k, _)| NaiveDate::parse_from_str(k, "%Y-%m-%d").ok());
                let span = first.map(|f| ((today.year() - f.year()) * 12 + today.month0() as i32 - f.month0() as i32 + 1).max(1) as u32).unwrap_or(1);
                months(span.clamp(6, 36))
            }
        }
    }

    fn streak(&self, today: NaiveDate) -> u32 {
        let has = |d: NaiveDate| self.day_secs(d) >= 30.0;
        // Today doesn't break it before you've listened.
        let mut d = if has(today) { today } else { match today.pred_opt() { Some(y) => y, None => return 0 } };
        let mut n = 0;
        while has(d) {
            n += 1;
            match d.pred_opt() {
                Some(p) => d = p,
                None => break,
            }
        }
        n
    }
}

/// "3 h 25 min", "42 min", "50 s".
pub fn duration_text(secs: f64) -> String {
    let m = (secs / 60.0).floor() as u64;
    if m >= 60 {
        format!("{} h {} min", m / 60, m % 60)
    } else if m >= 1 {
        format!("{m} min")
    } else {
        format!("{} s", secs.round() as u64)
    }
}

/// Minutes as a big number: "1,234".
pub fn minutes_text(secs: f64) -> String {
    thousands((secs / 60.0).floor() as u64)
}

/// A count with thousands marked: "12,345".
pub fn thousands(m: u64) -> String {
    let s = m.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Source;

    fn track(id: &str, artist: &str) -> Track {
        Track { id: id.into(), title: id.into(), artist: artist.into(), album: None, artwork: None, permalink: None, duration_ms: 200_000, source: Source::File { path: "x.mp3".into() } }
    }

    fn stats() -> Stats {
        Stats { saved: Saved::default(), current: None, last_frame: Instant::now(), dirty: false, last_save: Instant::now(), version: 0, artists: crate::artists::MainArtists::offline() }
    }

    #[test]
    fn counts_heard_time_and_plays() {
        let mut s = stats();
        let t = track("a", "Kanye");
        // 40 seconds in small steps: counted, and one play.
        let mut pos = 0.0;
        while pos < 40.0 {
            s.last_frame = Instant::now() - std::time::Duration::from_millis(500);
            pos += 0.5;
            s.update(Some(&t), 1, true, pos, 200.0);
        }
        let sum = s.summary(Range::Week);
        assert!((sum.secs - 39.5).abs() < 1.0, "{}", sum.secs);
        assert_eq!(sum.plays, 1);
        assert_eq!(sum.artists[0].0, "Kanye");
        // A jump on the seek bar isn't listening.
        s.last_frame = Instant::now() - std::time::Duration::from_millis(16);
        s.update(Some(&t), 1, true, 150.0, 200.0);
        assert!((s.summary(Range::Week).secs - 39.5).abs() < 1.0);
    }

    #[test]
    fn ranges_and_streak() {
        let mut s = stats();
        let today = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        s.saved.songs.insert("a".into(), track("a", "X"));
        for back in [0u64, 1, 2, 40] {
            let d = today.checked_sub_days(chrono::Days::new(back)).unwrap();
            s.saved.days.entry(day_key(d)).or_default().insert("a".into(), Day { secs: 600.0, plays: 2 });
        }
        assert_eq!(s.summary_on(Range::Week, today).plays, 6);
        assert_eq!(s.summary_on(Range::All, today).plays, 8);
        assert_eq!(s.summary_on(Range::Week, today).streak, 3);
        assert_eq!(s.summary_on(Range::Week, today).bars.len(), 7);
        assert_eq!(s.summary_on(Range::Year, today).bars.len(), 12);
        assert_eq!(minutes_text(75_000.0), "1,250");
        assert_eq!(duration_text(3700.0), "1 h 1 min");
    }
}
