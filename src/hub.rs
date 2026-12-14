//! The Hub: your listening statistics at the top (counted by Starlite, or
//! your Last.fm scrobbles), then the songs you play most, what you played
//! lately, and your music servers' playlists.

use std::collections::HashMap;

use egui::{pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use serde::{Deserialize, Serialize};

use crate::app::{smooth, Starlite};
use crate::glass::{El, Kind};
use crate::icons::Icons;
use crate::lfmstats::{Fetch, LfmStats};
use crate::library::Track;
use crate::pages::{card_row, card_row_ex, Card, CardAct};
use crate::stats::{duration_text, minutes_text, thousands, Range, Summary};
use crate::stream::Server;
use crate::widgets::{cover, font, pill, primary, text_trunc};

/// Where the statistics come from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum StatsSource {
    /// What Starlite counted itself.
    #[default]
    Local,
    /// Your Last.fm scrobbles.
    LastFm,
}

impl StatsSource {
    fn label(self) -> &'static str {
        match self {
            StatsSource::Local => "Local",
            StatsSource::LastFm => "Last.fm",
        }
    }
}

/// A part of the Hub.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Section {
    Stats,
    MostPlayed,
    Recent,
    Servers,
}

impl Section {
    pub const ALL: [Section; 4] = [Section::Stats, Section::MostPlayed, Section::Recent, Section::Servers];
    pub fn label(self) -> &'static str {
        match self {
            Section::Stats => "Listening statistics",
            Section::MostPlayed => "Most Played",
            Section::Recent => "Recently Played",
            Section::Servers => "Server playlists",
        }
    }
}

/// The Hub's choices (hub.json; Settings → Hub).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HubPrefs {
    pub source: StatsSource,
    /// The parts, top to bottom.
    pub order: Vec<Section>,
    pub hidden: Vec<Section>,
    /// Count what's played (off: nothing new is counted).
    pub counting: bool,
    /// The period it opens with.
    pub range: Range,
    /// Songs in Most Played.
    pub most_played: usize,
}

impl Default for HubPrefs {
    fn default() -> Self {
        HubPrefs { source: StatsSource::Local, order: Section::ALL.to_vec(), hidden: Vec::new(), counting: true, range: Range::Week, most_played: 10 }
    }
}

impl HubPrefs {
    fn file() -> std::path::PathBuf {
        crate::library::data_dir().join("hub.json")
    }
    fn load() -> Self {
        let mut p: HubPrefs = std::fs::read_to_string(Self::file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        // Each part once (also ones added in later versions).
        let mut seen = Vec::new();
        p.order.retain(|s| if seen.contains(s) { false } else { seen.push(*s); true });
        for s in Section::ALL {
            if !p.order.contains(&s) {
                p.order.push(s);
            }
        }
        p.most_played = if p.most_played <= 5 { 5 } else { 10 };
        p
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::file(), s);
        }
    }
}

/// The source menu (opens under its button).
pub struct SourceMenu {
    anchor: Rect,
    open_t: f32,
}

pub struct HubState {
    pub prefs: HubPrefs,
    pub range: Range,
    pub source: StatsSource,
    /// The summary drawn, and for which numbers / period.
    cache: Option<(u64, Range, f64, Summary)>,
    /// The card rows' scrolling: (now, target) by row.
    rows: HashMap<String, (f32, f32)>,
    /// The page's height last frame (for scrolling).
    height: f32,
    pub menu: Option<SourceMenu>,
    lfm: LfmStats,
    /// The Last.fm account the numbers are for.
    lfm_user: String,
}

impl Default for HubState {
    fn default() -> Self {
        let prefs = HubPrefs::load();
        HubState { range: prefs.range, source: prefs.source, prefs, cache: None, rows: HashMap::new(), height: 0.0, menu: None, lfm: LfmStats::default(), lfm_user: String::new() }
    }
}

/// What the statistics panel shows.
enum Shown {
    Numbers(Summary),
    /// Nothing counted yet / Last.fm isn't connected / loading / failed.
    Message(String, bool),
    Loading,
}

impl Starlite {
    #[allow(clippy::too_many_arguments)]
    pub fn hub_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, dt: f32, content: Rect, animating: &mut bool) {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        p.text(pos2(content.left(), 30.0), Align2::LEFT_TOP, "Hub", font(30.0, "bold"), theme.text());

        let shown = match self.hub.source {
            StatsSource::Local => {
                // Worked out again when the numbers changed (at most once a second).
                let now = self.time;
                let version = self.stats.version();
                let fresh = matches!(&self.hub.cache, Some((v, r, at, _)) if *r == self.hub.range && (*v == version || now - *at < 1.0));
                if !fresh {
                    let s = self.stats.summary(self.hub.range);
                    self.hub.cache = Some((version, self.hub.range, now, s));
                }
                if self.stats.is_empty() {
                    Shown::Message("Play some music and your statistics show up here.".into(), false)
                } else {
                    Shown::Numbers(self.hub.cache.as_ref().map(|c| c.3.clone()).unwrap_or_default())
                }
            }
            StatsSource::LastFm if !self.lastfm.prefs.connected() => Shown::Message("Connect Last.fm to see your scrobbles here.".into(), true),
            StatsSource::LastFm => {
                let (key, user) = (self.lastfm.prefs.api_key.clone(), self.lastfm.prefs.user.clone());
                // Another account: its own numbers.
                if self.hub.lfm_user != user {
                    self.hub.lfm.clear();
                    self.hub.lfm_user = user.clone();
                }
                match self.hub.lfm.get(self.hub.range, &key, &user, &ctx) {
                    Fetch::Ready(s) => Shown::Numbers(s),
                    Fetch::Loading => Shown::Loading,
                    Fetch::Failed(e) => Shown::Message(format!("Couldn't load your Last.fm statistics: {e}"), false),
                }
            }
        };
        let sum = match &shown {
            Shown::Numbers(s) => s.clone(),
            _ => Summary::default(),
        };
        let recent = self.stats.recent(20);

        let area = Rect::from_min_max(pos2(content.left() - 14.0, 82.0), pos2(content.right() + 8.0, content.bottom()));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        child.set_clip_rect(area);
        let from = els.len();
        let height = self.hub.height;
        let mut used = 0.0;
        let mut play: Option<(Vec<Track>, usize)> = None;
        let mut dl_card: Option<(Track, Pos2)> = None;
        let mut open: Option<(Server, crate::youtube::RemotePlaylist)> = None;
        let mut sa = egui::ScrollArea::vertical().id_salt("hub_scroll").auto_shrink([false, false]);
        // Debug: STARLITE_HUB_SCROLL=<points> starts the Hub scrolled down that far.
        static SCROLLED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if let Some(off) = std::env::var("STARLITE_HUB_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
            if SCROLLED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3 {
                sa = sa.vertical_scroll_offset(off);
            }
        }
        sa.show(&mut child, |ui| {
            let (all, _) = ui.allocate_exact_size(vec2(area.width() - 14.0, height.max(area.height() - 8.0)), Sense::hover());
            let x = all.left() + 14.0;
            let w = content.width();
            let mut y = all.top() + 14.0;

            let order: Vec<Section> = self.hub.prefs.order.iter().copied().filter(|s| !self.hub.prefs.hidden.contains(s)).collect();
            for part in order {
                match part {
                    Section::Stats => {
                        y = self.hub_stats(ui, icons, els, ppp, x, y, w, &shown, animating);
                    }

                    // The songs played most.
                    Section::MostPlayed => if !sum.songs.is_empty() {
                        let (end, pick) = self.hub_top_songs(ui, icons, els, ppp, x, y, w, &sum);
                        y = end;
                        if let Some(i) = pick {
                            let list: Vec<Track> = sum.songs.iter().map(|s| s.0.clone()).collect();
                            if sum.from_lastfm {
                                // Last.fm's songs play when Starlite has them.
                                match self.find_playable(&list[i]) {
                                    Some(t) => play = Some((vec![t], 0)),
                                    None => self.toast(format!("\u{201c}{}\u{201d} isn't in your music", list[i].title)),
                                }
                            } else {
                                play = Some((list, i));
                            }
                        }
                    }

                    // Played lately.
                    Section::Recent => if !recent.is_empty() {
                        let cards: Vec<Card> = recent.iter().map(|t| Card { art: t.artwork.clone(), title: t.title.clone(), sub: t.artist.clone() }).collect();
                        let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                        let (mut s, mut st) = self.hub.rows.get("recent").copied().unwrap_or_default();
                        match card_row_ex(ui, icons, els, ppp, dt, b, "Recently Played", "", &cards, &mut s, &mut st, false, None, theme, animating, "hub_recent", false, false, true) {
                            Some(CardAct::Play(i)) => play = Some((recent.clone(), i)),
                            Some(CardAct::Download(i, at)) => dl_card = Some((recent[i].clone(), at)),
                            None => {}
                        }
                        self.hub.rows.insert("recent".into(), (s, st));
                        y = b.bottom() + 20.0;
                    }

                    // Your music servers' playlists.
                    Section::Servers => for srv in [Server::Navidrome, Server::Jellyfin] {
                        if self.server_connected(srv).is_none() {
                            continue;
                        }
                        let (loaded, loading) = (self.st(srv).loaded, self.st(srv).loading);
                        if !loaded && !loading {
                            self.load_server(&ctx, srv);
                        }
                        let pls = self.st(srv).playlists.clone();
                        let error = self.st(srv).error.clone();
                        let cards: Vec<Card> = pls.iter().map(|p| Card { art: p.artwork.clone(), title: p.title.clone(), sub: format!("{} song{}", p.track_count, if p.track_count == 1 { "" } else { "s" }) }).collect();
                        let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                        let key = format!("srv_{}", srv.name());
                        let (mut s, mut st) = self.hub.rows.get(&key).copied().unwrap_or_default();
                        if let Some(i) = card_row(ui, icons, els, ppp, dt, b, &format!("{} Playlists", srv.name()), "", &cards, &mut s, &mut st, !loaded || loading, error.as_deref(), theme, animating, &key, true, false) {
                            open = Some((srv, pls[i].clone()));
                        }
                        self.hub.rows.insert(key, (s, st));
                        y = b.bottom() + 20.0;
                    }
                }
            }
            used = y - all.top();
        });
        crate::appearance::clip_els(els, from, area, ppp);
        self.hub.height = used + 24.0;

        if let Some((list, i)) = play {
            self.sound.click();
            self.play_list(list, i);
        }
        if let Some((t, at)) = dl_card {
            self.sound.click();
            self.open_download_popover(&ctx, at, t);
        }
        if let Some((srv, pl)) = open {
            self.sound.click();
            self.open_server_playlist(&ctx, srv, pl, false);
        }
    }

    /// A song from Last.fm, found in your music (by name and artist).
    fn find_playable(&self, want: &Track) -> Option<Track> {
        let norm = |s: &str| s.trim().to_lowercase();
        let (t, a) = (norm(&want.title), norm(&want.artist));
        let same = |x: &Track| norm(&x.title) == t && norm(&x.artist) == a;
        self.stats
            .recent(200)
            .into_iter()
            .find(same)
            .or_else(|| self.lib.downloaded.iter().find(|x| same(x)).cloned())
            .or_else(|| self.lib.playlists.iter().flat_map(|p| p.tracks.iter()).find(|x| same(x)).cloned())
    }

    /// The statistics panel. Returns where the next thing goes.
    #[allow(clippy::too_many_arguments)]
    fn hub_stats(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, x: f32, y: f32, w: f32, shown: &Shown, animating: &mut bool) -> f32 {
        let theme = self.theme;
        let p = ui.painter().clone();
        let ctx = ui.ctx().clone();
        let h = 316.0;
        let panel = Rect::from_min_size(pos2(x, y), vec2(w, h));
        els.push(El::rect(panel, ppp, 26.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
        p.text(pos2(panel.left() + 24.0, panel.top() + 32.0), Align2::LEFT_CENTER, "Listening", font(18.0, "bold"), theme.text());

        // Top right: where the numbers come from, and the period.
        let src_w = 118.0;
        let src = Rect::from_min_size(pos2(panel.right() - 20.0 - src_w, panel.top() + 16.0), vec2(src_w, 32.0));
        if dropdown(ui, els, ppp, icons, Id::new("hub_source"), src, self.hub.source.label(), self.hub.menu.is_some(), theme).clicked() {
            self.sound.click();
            self.hub.menu = if self.hub.menu.is_some() { None } else { Some(SourceMenu { anchor: src, open_t: 0.0 }) };
        }
        let mut px = src.left() - 14.0;
        for r in Range::ALL.iter().rev() {
            let pw = if *r == Range::All { 84.0 } else { 66.0 };
            px -= pw;
            let rr = Rect::from_min_size(pos2(px, src.top()), vec2(pw, 32.0));
            // The one shown is filled with the accent.
            let id = Id::new(("hub_range", r.label()));
            let resp = if self.hub.range == *r { primary(ui, icons, id, rr, r.label(), None, theme) } else { pill(ui, icons, els, ppp, id, rr, r.label(), None, false, true, theme) };
            if resp.clicked() && self.hub.range != *r {
                self.sound.click();
                self.hub.range = *r;
            }
            px -= 6.0;
        }

        let sum = match shown {
            Shown::Numbers(s) => s,
            Shown::Loading => {
                let t = ctx.input(|i| i.time) as f32;
                icons.paint_rotated(ui, "loader-circle", pos2(panel.center().x, panel.center().y - 14.0), 24.0, theme.text_dim(), t * 5.0);
                p.text(pos2(panel.center().x, panel.center().y + 20.0), Align2::CENTER_CENTER, "Loading your Last.fm statistics\u{2026}", font(14.0, "semibold"), theme.text_dim());
                *animating = true;
                return panel.bottom() + 20.0;
            }
            Shown::Message(msg, connect) => {
                icons.paint(ui, if *connect { "lastfm" } else { "headphones" }, pos2(panel.center().x, panel.center().y - 22.0), 28.0, theme.text_dim());
                text_trunc(&p, pos2(panel.center().x, panel.center().y + 16.0), Align2::CENTER_CENTER, msg, font(14.0, "semibold"), theme.text_dim(), w - 60.0);
                if *connect {
                    let b = Rect::from_center_size(pos2(panel.center().x, panel.center().y + 62.0), vec2(170.0, 36.0));
                    if pill(ui, icons, els, ppp, Id::new("hub_lfm_connect"), b, "Last.fm Settings", None, true, true, theme).clicked() {
                        self.sound.click();
                        self.open_service(4);
                    }
                }
                return panel.bottom() + 20.0;
            }
        };
        let lfm = sum.from_lastfm;

        // Left: the numbers and the bars. Right: top artists (if there's room).
        let side = w >= 760.0;
        let left_w = if side { (w * 0.62).min(w - 300.0) } else { w };
        let lx = panel.left() + 24.0;
        let per_day = {
            let days = match self.hub.range {
                Range::Week => 7.0,
                Range::Month => 30.0,
                Range::Year => 365.0,
                Range::All => (sum.bars.len() as f64 * 30.4).max(1.0),
            };
            (sum.plays as f64 / days).round() as u64
        };
        let numbers: [(String, &str); 4] = if lfm {
            [
                (thousands(sum.plays as u64), "scrobbles"),
                (sum.artist_count.to_string(), if sum.artist_count == 1 { "artist" } else { "artists" }),
                (sum.song_count.to_string(), if sum.song_count == 1 { "song" } else { "songs" }),
                (per_day.to_string(), "a day"),
            ]
        } else {
            [
                (minutes_text(sum.secs), "minutes listened"),
                (sum.plays.to_string(), if sum.plays == 1 { "play" } else { "plays" }),
                (sum.artist_count.to_string(), if sum.artist_count == 1 { "artist" } else { "artists" }),
                (sum.streak.to_string(), "day streak"),
            ]
        };
        let cell = (left_w - 48.0) / numbers.len() as f32;
        for (i, (v, label)) in numbers.iter().enumerate() {
            let cx = lx + i as f32 * cell;
            text_trunc(&p, pos2(cx, panel.top() + 84.0), Align2::LEFT_CENTER, v, font(30.0, "bold"), if i == 0 { theme.accent() } else { theme.text() }, cell - 8.0);
            text_trunc(&p, pos2(cx, panel.top() + 112.0), Align2::LEFT_CENTER, label, font(12.5, "regular"), theme.text_dim(), cell - 8.0);
        }

        // One bar per day (week, month) or month (year, all time).
        let chart = Rect::from_min_max(pos2(lx, panel.top() + 146.0), pos2(panel.left() + left_w - 24.0, panel.bottom() - 40.0));
        let n = sum.bars.len().max(1) as f32;
        let gap = if n > 14.0 { 4.0 } else { 10.0 };
        let bw = ((chart.width() - gap * (n - 1.0)) / n).max(2.0);
        let top = sum.bars.iter().map(|b| b.1).fold(0.0_f64, f64::max).max(if lfm { 1.0 } else { 60.0 });
        let base = theme.accent();
        for (i, (label, v)) in sum.bars.iter().enumerate() {
            let bx = chart.left() + i as f32 * (bw + gap);
            let col = Rect::from_min_max(pos2(bx, chart.top()), pos2(bx + bw, chart.bottom()));
            let id = Id::new(("hub_bar", i));
            let tip = if lfm { format!("{label}: {} scrobble{}", *v as u64, if *v as u64 == 1 { "" } else { "s" }) } else { format!("{label}: {}", duration_text(*v)) };
            let resp = ui.interact(col, id, Sense::hover()).on_hover_text(tip);
            let hv = ctx.animate_bool_with_time(id, resp.hovered(), 0.14);
            // Grow into place when the period changes.
            let grown = ctx.animate_value_with_time(id.with((self.hub.range.label(), lfm)), (*v / top) as f32, 0.35);
            let bh = (chart.height() * grown).max(3.0);
            let bar = Rect::from_min_max(pos2(bx, chart.bottom() - bh), pos2(bx + bw, chart.bottom()));
            let last = i + 1 == sum.bars.len();
            let alpha = if last { 1.0 } else { 0.45 + 0.4 * hv };
            p.rect_filled(bar, CornerRadius::same((bw * 0.5).min(5.0) as u8), base.gamma_multiply(alpha));
            // Labels: every one for a week or a year, every fifth for a month.
            let show = n <= 12.0 || (sum.bars.len() - 1 - i) % 5 == 0;
            if show {
                p.text(pos2(bx + bw * 0.5, chart.bottom() + 16.0), Align2::CENTER_CENTER, label, font(11.0, if last { "semibold" } else { "regular" }), if last { theme.text() } else { theme.text_dim() });
            }
        }

        if side {
            // Top artists.
            let rx = panel.left() + left_w + 8.0;
            p.line_segment([pos2(rx - 8.0, panel.top() + 66.0), pos2(rx - 8.0, panel.bottom() - 24.0)], Stroke::new(1.0_f32, theme.hairline()));
            let rw = panel.right() - rx - 24.0;
            p.text(pos2(rx + 16.0, panel.top() + 84.0), Align2::LEFT_CENTER, "Top artists", font(13.5, "semibold"), theme.text_dim());
            if sum.artists.is_empty() {
                p.text(pos2(rx + 16.0, panel.top() + 118.0), Align2::LEFT_CENTER, "Nothing in this period yet", font(13.0, "regular"), theme.text_dim());
            }
            let weight = |a: &(String, f64, u32)| if lfm { a.2 as f64 } else { a.1 };
            let most = sum.artists.first().map(weight).unwrap_or(1.0).max(1.0);
            for (i, a) in sum.artists.iter().take(5).enumerate() {
                let ry = panel.top() + 116.0 + i as f32 * 38.0;
                p.text(pos2(rx + 16.0, ry), Align2::LEFT_CENTER, format!("{}", i + 1), font(13.0, "semibold"), theme.text_dim());
                let t = if lfm { format!("{} plays", a.2) } else { duration_text(a.1) };
                let tr = p.text(pos2(rx + 16.0 + rw, ry), Align2::RIGHT_CENTER, &t, font(12.5, "regular"), theme.text_dim());
                text_trunc(&p, pos2(rx + 40.0, ry), Align2::LEFT_CENTER, &a.0, font(14.0, "semibold"), theme.text(), (tr.left() - rx - 52.0).max(40.0));
                // How it compares with the top one.
                let line = Rect::from_min_size(pos2(rx + 40.0, ry + 13.0), vec2((rw - 24.0) * (weight(a) / most) as f32, 3.0));
                p.rect_filled(line, CornerRadius::same(2), theme.accent().gamma_multiply(0.5));
            }
        }
        panel.bottom() + 20.0
    }

    /// The songs played most in the period. Returns (where the next thing
    /// goes, the song clicked).
    #[allow(clippy::too_many_arguments)]
    fn hub_top_songs(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, x: f32, y: f32, w: f32, sum: &Summary) -> (f32, Option<usize>) {
        let theme = self.theme;
        let p = ui.painter().clone();
        let ctx = ui.ctx().clone();
        // Two columns when there's room.
        let shown = sum.songs.len().min(self.hub.prefs.most_played);
        let cols = if w >= 820.0 && shown > 5 { 2 } else { 1 };
        let rows = shown.div_ceil(cols);
        let row_h = 56.0;
        let panel = Rect::from_min_size(pos2(x, y), vec2(w, 62.0 + rows as f32 * row_h + 12.0));
        els.push(El::rect(panel, ppp, 26.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
        p.text(pos2(panel.left() + 24.0, panel.top() + 30.0), Align2::LEFT_CENTER, "Most Played", font(18.0, "bold"), theme.text());
        if sum.from_lastfm {
            p.text(pos2(panel.left() + 140.0, panel.top() + 31.0), Align2::LEFT_CENTER, "on Last.fm", font(12.0, "regular"), theme.text_dim());
        }
        let col_w = (w - 32.0) / cols as f32;
        let now_id = self.now.as_ref().map(|t| (t.title.to_lowercase(), t.artist.to_lowercase()));
        let mut pick = None;
        for (i, (t, secs, plays)) in sum.songs.iter().take(shown).enumerate() {
            let (c, r) = (i / rows, i % rows);
            let row = Rect::from_min_size(pos2(panel.left() + 16.0 + c as f32 * col_w, panel.top() + 58.0 + r as f32 * row_h), vec2(col_w - 8.0, row_h - 4.0));
            let id = Id::new(("hub_song", i));
            let resp = ui.interact(row, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let hv = ctx.animate_bool_with_time(id, resp.hovered(), 0.14);
            if hv > 0.0 {
                let fill = if theme.is_light() { Color32::from_black_alpha((12.0 * hv) as u8) } else { Color32::from_white_alpha((12.0 * hv) as u8) };
                p.rect_filled(row, CornerRadius::same(12), fill);
            }
            let playing = now_id.as_ref() == Some(&(t.title.to_lowercase(), t.artist.to_lowercase()));
            p.text(pos2(row.left() + 18.0, row.center().y), Align2::CENTER_CENTER, format!("{}", i + 1), font(13.5, "semibold"), if playing { theme.accent() } else { theme.text_dim() });
            let art = Rect::from_min_size(pos2(row.left() + 36.0, row.center().y - 20.0), vec2(40.0, 40.0));
            cover(ui, icons, art, t.artwork.as_deref(), 8.0, "disc-3", theme);
            let right = if sum.from_lastfm { format!("{} scrobble{}", plays, if *plays == 1 { "" } else { "s" }) } else { format!("{} play{} · {}", plays, if *plays == 1 { "" } else { "s" }, duration_text(*secs)) };
            let rr = p.text(pos2(row.right() - 12.0, row.center().y), Align2::RIGHT_CENTER, &right, font(12.5, "regular"), theme.text_dim());
            let tw = (rr.left() - art.right() - 26.0).max(40.0);
            text_trunc(&p, pos2(art.right() + 12.0, row.center().y - 9.0), Align2::LEFT_CENTER, &t.title, font(14.0, "semibold"), if playing { theme.accent() } else { theme.text() }, tw);
            text_trunc(&p, pos2(art.right() + 12.0, row.center().y + 10.0), Align2::LEFT_CENTER, &t.artist, font(12.5, "regular"), theme.text_dim(), tw);
            if resp.clicked() {
                pick = Some(i);
            }
        }
        (panel.bottom() + 20.0, pick)
    }

    /// The source menu: Local or Last.fm, the one in use ticked.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_hub_menu(&mut self, ui: &mut Ui, icons: &mut Icons, ppp: f32, dt: f32, full: Rect, time: f32, nav_w: f32, animating: &mut bool) {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let connected = self.lastfm.prefs.connected();
        let Some(menu) = self.hub.menu.as_mut() else { return };
        menu.open_t = (menu.open_t + dt * 8.0).min(1.0);
        if menu.open_t < 1.0 {
            *animating = true;
        }
        let ot = smooth(menu.open_t);
        let back = ui.interact(full, ui.id().with("hub_menu_back"), Sense::click());
        let w = 250.0;
        let panel = Rect::from_min_size(pos2(menu.anchor.right() - w, menu.anchor.bottom() + 8.0 - 8.0 * (1.0 - ot)), vec2(w, 16.0 + 2.0 * 52.0));
        let mut els = vec![El::rect(panel, ppp, 18.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0)];
        let slot = ui.painter().add(egui::Shape::Noop);
        let p = ui.painter().clone();
        let (fg, dim) = (theme.text().gamma_multiply(ot), theme.text_dim().gamma_multiply(ot));
        let mut picked = None;
        let rows = [
            (StatsSource::Local, "Counted by Starlite"),
            (StatsSource::LastFm, if connected { "Your scrobbles" } else { "Connect it in Settings first" }),
        ];
        for (i, (s, sub)) in rows.iter().enumerate() {
            let r = Rect::from_min_size(pos2(panel.left() + 8.0, panel.top() + 8.0 + i as f32 * 52.0), vec2(w - 16.0, 50.0));
            let id = Id::new(("hub_menu_row", i));
            let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let hv = ctx.animate_bool_with_time(id.with("h"), resp.hovered(), 0.14);
            *animating |= hv > 0.0 && hv < 1.0;
            if hv > 0.001 {
                els.push(El::rect(r, ppp, 12.0, hv, 2.0, Kind::Layered, 0.3, 0.0));
            }
            let on = self.hub.source == *s;
            p.text(pos2(r.left() + 14.0, r.center().y - 9.0), Align2::LEFT_CENTER, s.label(), font(13.5, if on { "semibold" } else { "regular" }), fg);
            p.text(pos2(r.left() + 14.0, r.center().y + 10.0), Align2::LEFT_CENTER, *sub, font(11.5, "regular"), dim);
            if on {
                icons.paint(ui, "check", pos2(r.right() - 18.0, r.center().y), 16.0, theme.accent().gamma_multiply(ot));
            }
            if resp.clicked() {
                picked = Some(*s);
            }
        }
        let mut frame = self.base_frame(full, ppp, time, nav_w);
        frame.overlay = true;
        self.set_frame(ui, slot, full, frame, &els);
        if let Some(s) = picked {
            self.sound.click();
            self.hub.source = s;
            self.hub.menu = None;
            self.hub.prefs.source = s;
            self.hub.prefs.save();
            return;
        }
        let inside = back.interact_pointer_pos().is_some_and(|q| panel.contains(q));
        if (back.clicked() && !inside) || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.hub.menu = None;
        }
    }
}

/// A button that opens a menu: its value, and a small chevron.
#[allow(clippy::too_many_arguments)]
fn dropdown(ui: &Ui, els: &mut Vec<El>, ppp: f32, icons: &mut Icons, id: Id, r: Rect, label: &str, open: bool, theme: crate::theme::Theme) -> egui::Response {
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let ctx = ui.ctx();
    let h = ctx.animate_bool_with_time(id.with("h"), resp.hovered() || open, 0.16);
    let pr = ctx.animate_bool_with_time(id.with("p"), resp.is_pointer_button_down_on(), 0.09);
    let rr = Rect::from_center_size(r.center(), r.size() + Vec2::splat(4.0 * pr));
    els.push(El::rect(rr, ppp, rr.height() * 0.5, 1.0, 4.0 + 3.0 * h, Kind::Layered, 0.45 * h, pr));
    let p = ui.painter();
    p.text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, label, font(13.5, "semibold"), theme.text());
    let turn = ctx.animate_bool_with_time(id.with("open"), open, 0.16);
    icons.paint_rotated(ui, "chevron-down", Pos2::new(r.right() - 18.0, r.center().y), 15.0, theme.text_dim(), std::f32::consts::PI * turn);
    resp
}

impl Starlite {
    /// Settings → Hub: which parts show and in what order, the statistics.
    #[allow(clippy::too_many_arguments)]
    pub fn hub_settings_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, x: f32, y: f32, w: f32) -> f32 {
        use crate::settings::{note, row_h, row_hover, row_label, switch_row, Group};
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let mut prefs = self.hub.prefs.clone();

        // The statistics.
        let mut g = Group::new(ui, els, theme, x, y, w, Some("Statistics"));
        switch_row(ui, theme, &mut g, Id::new("hub_counting"), "Count what I listen to", Some("Off: Starlite stops counting (what's counted stays)"), &mut prefs.counting);
        let sources = [StatsSource::Local.label(), StatsSource::LastFm.label()];
        if let Some(i) = self.choice_row(ui, els, ppp, &mut g, "hub_set_source", "Numbers from", None, &sources, if prefs.source == StatsSource::LastFm { 1 } else { 0 }, 86.0) {
            prefs.source = if i == 1 { StatsSource::LastFm } else { StatsSource::Local };
        }
        let ranges: Vec<&str> = Range::ALL.iter().map(|r| r.label()).collect();
        if let Some(i) = self.choice_row(ui, els, ppp, &mut g, "hub_set_range", "Opens with", None, &ranges, Range::ALL.iter().position(|r| *r == prefs.range).unwrap_or(0), 78.0) {
            prefs.range = Range::ALL[i];
        }
        if let Some(i) = self.choice_row(ui, els, ppp, &mut g, "hub_set_count", "Most Played shows", Some("songs"), &["5", "10"], if prefs.most_played <= 5 { 0 } else { 1 }, 54.0) {
            prefs.most_played = if i == 0 { 5 } else { 10 };
        }
        let y = g.end(els, ppp);

        // The parts: shown or not, and moved up or down.
        let mut g = Group::new(ui, els, theme, x, y, w, Some("Sections"));
        let n = prefs.order.len();
        let mut swap: Option<(usize, usize)> = None;
        for (i, part) in prefs.order.clone().into_iter().enumerate() {
            let r = g.row(ui, theme, row_h(false));
            let id = Id::new(("hub_part", i));
            let mut on = !prefs.hidden.contains(&part);
            let resp = ui.interact(Rect::from_min_max(r.min, pos2(r.right() - 150.0, r.bottom())), id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            row_hover(ui, theme, r, ctx.animate_bool_with_time(id.with("h"), resp.hovered(), 0.12));
            row_label(ui, theme, r, part.label(), None, r.width() - 160.0);
            if resp.clicked() {
                on = !on;
            }
            // Up and down.
            for (k, (dir, angle)) in [(-1i32, std::f32::consts::FRAC_PI_2), (1, -std::f32::consts::FRAC_PI_2)].into_iter().enumerate() {
                let c = pos2(r.right() - 120.0 + k as f32 * 34.0, r.center().y);
                let can = if dir < 0 { i > 0 } else { i + 1 < n };
                let bid = id.with(("move", k));
                let b = ui.interact(Rect::from_center_size(c, Vec2::splat(28.0)), bid, if can { Sense::click() } else { Sense::hover() });
                let b = if can { b.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(if dir < 0 { "Move up" } else { "Move down" }) } else { b };
                let h = ctx.animate_bool_with_time(bid, b.hovered() && can, 0.14);
                if h > 0.0 {
                    let fill = if theme.is_light() { Color32::from_black_alpha((14.0 * h) as u8) } else { Color32::from_white_alpha((16.0 * h) as u8) };
                    ui.painter().circle_filled(c, 14.0, fill);
                }
                let tint = if can { theme.text_dim().lerp_to_gamma(theme.text(), h) } else { theme.text_dim().gamma_multiply(0.35) };
                icons.paint_rotated(ui, "chevron-left", c, 15.0, tint, angle);
                if b.clicked() && can {
                    swap = Some((i, (i as i32 + dir) as usize));
                }
            }
            crate::pages::switch(ui, id.with("sw"), pos2(r.right() - 20.0, r.center().y), on, theme);
            let sw = ui.interact(Rect::from_center_size(pos2(r.right() - 20.0, r.center().y), vec2(44.0, 28.0)), id.with("swc"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if sw.clicked() {
                on = !on;
            }
            if on {
                prefs.hidden.retain(|s| *s != part);
            } else if !prefs.hidden.contains(&part) {
                prefs.hidden.push(part);
            }
        }
        if let Some((a, b)) = swap {
            prefs.order.swap(a, b);
        }
        let y = g.end(els, ppp);
        let y = note(ui, theme, x, y, w, "Server playlists show a row for each connected server (Navidrome, Jellyfin).");

        if prefs != self.hub.prefs {
            self.sound.click();
            if prefs.source != self.hub.prefs.source {
                self.hub.source = prefs.source;
            }
            if prefs.range != self.hub.prefs.range {
                self.hub.range = prefs.range;
            }
            self.hub.prefs = prefs;
            self.hub.prefs.save();
        }
        y
    }
}
