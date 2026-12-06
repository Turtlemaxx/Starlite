//! The Hub's statistics from Last.fm (instead of what Starlite counted
//! itself): your scrobbles, top songs and artists for the period, and a bar
//! per day or month. Asked for in the background, kept for ten minutes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde_json::Value;

use crate::library::{Source, Track};
use crate::stats::{Range, Summary};

const API: &str = "https://ws.audioscrobbler.com/2.0/";

#[derive(Clone)]
pub enum Fetch {
    Loading,
    Ready(Summary),
    Failed(String),
}

struct Entry {
    at: Instant,
    fetch: Fetch,
    /// Being asked for right now.
    busy: bool,
}

#[derive(Default)]
pub struct LfmStats {
    got: Arc<Mutex<HashMap<Range, Entry>>>,
}

fn get(method: &str, key: &str, params: &[(&str, String)]) -> Result<Value, String> {
    let api = std::env::var("STARLITE_LASTFM_API").unwrap_or_else(|_| API.to_string());
    let mut req = ureq::get(&api).timeout(Duration::from_secs(12)).set("User-Agent", concat!("Starlite v", env!("CARGO_PKG_VERSION"))).query("method", method).query("api_key", key).query("format", "json");
    for (k, v) in params {
        req = req.query(k, v);
    }
    let v: Value = match req.call() {
        Ok(r) => r.into_json().map_err(|_| "Last.fm sent something unexpected".to_string())?,
        Err(ureq::Error::Status(code, r)) => r.into_json().map_err(|_| format!("Last.fm answered with error {code}"))?,
        Err(ureq::Error::Transport(t)) => return Err(format!("Can't reach Last.fm ({})", t.kind())),
    };
    if let Some(m) = v["error"].as_i64().map(|_| v["message"].as_str().unwrap_or("Last.fm refused the request").to_string()) {
        return Err(m);
    }
    Ok(v)
}

/// A number Last.fm sends as text or as a number.
fn num(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

/// Unix time at the start of a local day.
fn day_start(d: NaiveDate) -> i64 {
    d.and_hms_opt(0, 0, 0).and_then(|t| Local.from_local_datetime(&t).earliest()).map(|t| t.timestamp()).unwrap_or(0)
}

fn period(r: Range) -> &'static str {
    match r {
        Range::Week => "7day",
        Range::Month => "1month",
        Range::Year => "12month",
        Range::All => "overall",
    }
}

/// Scrobbles between two times (Unix seconds).
fn scrobbles(key: &str, user: &str, from: i64, to: i64) -> Result<u64, String> {
    std::thread::sleep(Duration::from_millis(220));
    let v = get("user.getRecentTracks", key, &[("user", user.to_string()), ("from", from.to_string()), ("to", to.to_string()), ("limit", "1".into())])?;
    Ok(num(&v["recenttracks"]["@attr"]["total"]))
}

fn fetch(key: &str, user: &str, range: Range) -> Result<Summary, String> {
    let today = Local::now().date_naive();
    let now = Local::now().timestamp();
    let mut s = Summary { from_lastfm: true, ..Default::default() };

    let v = get("user.getTopArtists", key, &[("user", user.to_string()), ("period", period(range).into()), ("limit", "10".into())])?;
    s.artist_count = num(&v["topartists"]["@attr"]["total"]) as usize;
    s.artists = v["topartists"]["artist"].as_array().map(|a| a.iter().map(|x| (x["name"].as_str().unwrap_or("").to_string(), 0.0, num(&x["playcount"]) as u32)).filter(|x| !x.0.is_empty()).collect()).unwrap_or_default();

    let v = get("user.getTopTracks", key, &[("user", user.to_string()), ("period", period(range).into()), ("limit", "10".into())])?;
    s.song_count = num(&v["toptracks"]["@attr"]["total"]) as usize;
    s.songs = v["toptracks"]["track"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    let (title, artist) = (x["name"].as_str().unwrap_or("").to_string(), x["artist"]["name"].as_str().unwrap_or("").to_string());
                    // Last.fm's song pictures are mostly its grey star now: none then.
                    let art = x["image"].as_array().and_then(|i| i.last()).and_then(|i| i["#text"].as_str()).filter(|u| !u.is_empty() && !u.contains("2a96cbd8b46e442fc41c2b86b821562f")).map(str::to_string);
                    let t = Track { id: format!("lastfm:{artist}\u{1f}{title}"), title, artist, album: None, artwork: art, permalink: None, duration_ms: num(&x["duration"]) * 1000, source: Source::File { path: Default::default() } };
                    (t, 0.0, num(&x["playcount"]) as u32)
                })
                .collect()
        })
        .unwrap_or_default();

    // The bars: scrobbles per day (week, month) or per month (year, all time).
    let months = |n: i32| -> Vec<(String, NaiveDate, NaiveDate)> {
        (0..n)
            .rev()
            .filter_map(|back| {
                let total = today.year() * 12 + today.month0() as i32 - back;
                let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
                let start = NaiveDate::from_ymd_opt(y, m, 1)?;
                let next = if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1)? } else { NaiveDate::from_ymd_opt(y, m + 1, 1)? };
                Some((start.format("%b").to_string(), start, next))
            })
            .collect()
    };
    let buckets: Vec<(String, NaiveDate, NaiveDate)> = match range {
        Range::Week | Range::Month => {
            let n = if range == Range::Week { 7 } else { 30 };
            (0..n)
                .rev()
                .filter_map(|back| {
                    let d = today.checked_sub_days(chrono::Days::new(back))?;
                    let label = if n == 7 { d.format("%a").to_string() } else { d.day().to_string() };
                    Some((label, d, d.succ_opt()?))
                })
                .collect()
        }
        Range::Year => months(12),
        Range::All => {
            let info = get("user.getInfo", key, &[("user", user.to_string())])?;
            s.plays = num(&info["user"]["playcount"]) as u32;
            let reg = num(&info["user"]["registered"]["unixtime"]).max(num(&info["user"]["registered"]["#text"])) as i64;
            let first = Local.timestamp_opt(reg, 0).single().map(|t| t.date_naive()).unwrap_or(today);
            let span = ((today.year() - first.year()) * 12 + today.month0() as i32 - first.month0() as i32 + 1).clamp(6, 36);
            months(span)
        }
    };
    for (label, from, to) in &buckets {
        let n = scrobbles(key, user, day_start(*from), day_start(*to).min(now))?;
        s.bars.push((label.clone(), n as f64));
    }
    if range != Range::All {
        s.plays = s.bars.iter().map(|b| b.1 as u32).sum();
    }
    Ok(s)
}

impl LfmStats {
    /// What there is for the period; asks Last.fm when there's nothing yet
    /// or it's over ten minutes old (the old numbers stay up meanwhile).
    pub fn get(&self, range: Range, key: &str, user: &str, ctx: &egui::Context) -> Fetch {
        let mut got = self.got.lock().unwrap();
        let e = got.entry(range).or_insert(Entry { at: Instant::now(), fetch: Fetch::Loading, busy: false });
        let due = !e.busy
            && match e.fetch {
                Fetch::Loading => true,
                Fetch::Ready(_) => e.at.elapsed() > Duration::from_secs(600),
                Fetch::Failed(_) => e.at.elapsed() > Duration::from_secs(30),
            };
        if due {
            e.busy = true;
            let (key, user, all, ctx) = (key.to_string(), user.to_string(), self.got.clone(), ctx.clone());
            std::thread::spawn(move || {
                let f = match fetch(&key, &user, range) {
                    Ok(s) => Fetch::Ready(s),
                    Err(e) => Fetch::Failed(e),
                };
                if let Some(e) = all.lock().unwrap().get_mut(&range) {
                    *e = Entry { at: Instant::now(), fetch: f, busy: false };
                }
                ctx.request_repaint();
            });
        }
        e.fetch.clone()
    }

    /// Forget everything (another account, or asked to reload).
    pub fn clear(&self) {
        self.got.lock().unwrap().clear();
    }
}
