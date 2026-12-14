//! Page contents: Explore, Navidrome, playlists (yours, Liked, Downloaded,
//! YouTube, Navidrome) and Settings.

use egui::{pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Rect, Sense, Ui, Vec2};

use crate::app::{Starlite, View};
use crate::glass::{El, Kind};
use crate::icons::Icons;
use crate::library::{downloads_dir, Cover, Track, DOWNLOADED_ID, LIKED_ID};
use crate::stream::Server;
use crate::theme::Theme;
use crate::widgets::{cover, field, filter_tracks, fmt_duration, font, icon_button, pill, playlist_cover, search_field, text_trunc};

pub(crate) struct Card {
    pub art: Option<String>,
    pub title: String,
    pub sub: String,
}

enum Header {
    Local(Cover),
    Url(Option<String>),
}

enum PlKind {
    User(String),
    Liked,
    Downloaded,
    Remote,
}

enum RowAct {
    Play(usize),
    Artist(String),
    Like(Track),
    Remove(String),
    Radio(Track),
    Download(Track, egui::Pos2),
}

pub(crate) enum CardAct {
    Play(usize),
    Download(usize, egui::Pos2),
}

#[derive(Clone, Copy)]
enum BackTo {
    Server(Server),
    Explore,
}

impl Starlite {
    #[allow(clippy::too_many_arguments)]
    pub fn draw_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, dt: f32, content: Rect, animating: &mut bool) {
        match self.view.clone() {
            View::Hub => self.hub_page(ui, icons, els, ppp, dt, content, animating),
            View::Artist(_) => self.artist_page(ui, icons, els, ppp, content, animating),
            View::Explore if !self.yt.enabled() => self.view = self.home_view(),
            View::Explore => self.explore_page(ui, icons, els, ppp, dt, content, animating),
            View::Settings => self.settings_page(ui, icons, els, ppp, content),
            View::Playlist(id) => self.local_playlist_page(ui, icons, els, ppp, content, &id),
            View::YtPlaylist => self.yt_playlist_page(ui, icons, els, ppp, content, animating),
            View::YtArtist => self.yt_artist_page(ui, icons, els, ppp, dt, content, animating),
            View::Server(s) => self.server_page(ui, icons, els, ppp, content, animating, s),
        }
    }

    // ── Music servers (Navidrome, Jellyfin) ────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn server_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, content: Rect, animating: &mut bool, s: Server) {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let Some((url, user)) = self.server_connected(s) else {
            // Not connected (any more): its sign-in is in Settings → Services.
            self.open_service(s as usize);
            return;
        };

        let title_r = p.text(pos2(content.left(), 30.0), Align2::LEFT_TOP, s.name(), font(30.0, "bold"), theme.text());
        // Connected: refresh, who / where, disconnect.
        let loading = self.st(s).loading;
        let rc = pos2(title_r.right() + 30.0, title_r.center().y + 1.0);
        let r = icon_button(ui, icons, els, ppp, Id::new("nd_refresh"), rc, 38.0, "rotate-cw", false, false, theme).on_hover_text("Reload playlists");
        if loading {
            let t = ctx.input(|i| i.time) as f32;
            ui.painter().circle_filled(rc, 13.0, theme_bg(theme));
            icons.paint_rotated(ui, "rotate-cw", rc, 17.0, theme.text(), t * 5.0);
            *animating = true;
        }
        if r.clicked() && !loading {
            self.sound.click();
            self.load_server(&ctx, s);
        }
        let host = url.split("://").nth(1).unwrap_or(&url).to_string();
        let who = text_trunc(&p, pos2(rc.x + 34.0, rc.y), Align2::LEFT_CENTER, &format!("{user} · {host}"), font(13.0, "regular"), theme.text_dim(), (content.right() - rc.x - 300.0).max(60.0));
        let dr = Rect::from_min_size(pos2(who.right() + 16.0, rc.y - 16.0), vec2(112.0, 32.0));
        if pill(ui, icons, els, ppp, Id::new("nd_disconnect"), dr, "Disconnect", None, false, false, theme).clicked() {
            self.sound.click();
            self.disconnect_server(s);
            return;
        }

        // The server's playlists as a grid of cards.
        let area = Rect::from_min_max(pos2(content.left(), 96.0), pos2(content.right(), content.bottom()));
        els.push(El::rect(area, ppp, 26.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
        let inner = area.shrink2(vec2(24.0, 22.0));
        let pls = self.st(s).playlists.clone();
        if pls.is_empty() {
            let msg = if loading || !self.st(s).loaded {
                if !loading {
                    self.load_server(&ctx, s);
                }
                "Loading playlists…".to_string()
            } else if let Some(e) = &self.st(s).error {
                e.clone()
            } else {
                "No playlists on your server yet".to_string()
            };
            text_trunc(&p, pos2(inner.center().x, inner.top() + 50.0), Align2::CENTER_CENTER, &msg, font(15.0, "semibold"), theme.text(), inner.width() - 40.0);
            return;
        }
        let gap = 18.0;
        let cols = ((inner.width() + gap) / (170.0 + gap)).floor().max(1.0);
        let cw = (inner.width() - gap * (cols - 1.0)) / cols;
        let ch = cw + 48.0;
        let mut open = None;
        let mut menu = None;
        let linked: Vec<String> = self.lib.nd_links.iter().filter(|l| l.server == s).map(|l| l.id.clone()).collect();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(inner.expand(10.0).intersect(area.shrink(2.0)));
        egui::ScrollArea::vertical().id_salt(("srv_grid", s.name())).auto_shrink([false, false]).show(&mut child, |ui| {
            let rows = (pls.len() as f32 / cols).ceil();
            let (all, _) = ui.allocate_exact_size(vec2(inner.width(), rows * (ch + gap) - gap), Sense::hover());
            for (i, pl) in pls.iter().enumerate() {
                let (c, r) = ((i as f32 % cols), (i as f32 / cols).floor());
                let card = Rect::from_min_size(all.min + vec2(c * (cw + gap), r * (ch + gap)), vec2(cw, ch));
                if !ui.is_rect_visible(card) {
                    continue;
                }
                let resp = ui.interact(card, Id::new(("srv_pl", s.name(), &pl.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                let resp = if linked.contains(&pl.id) { resp.on_hover_text("In your playlists (right-click to remove)") } else { resp.on_hover_text("Right-click to add it to your playlists") };
                let h = ui.ctx().animate_bool_with_time(Id::new(("srv_pl_h", s.name(), &pl.id)), resp.hovered(), 0.15);
                if h > 0.0 {
                    let c = if theme.is_light() { Color32::from_black_alpha((14.0 * h) as u8) } else { Color32::from_white_alpha((14.0 * h) as u8) };
                    ui.painter().rect_filled(card.expand(6.0), CornerRadius::same(16), c);
                }
                let art = Rect::from_min_size(card.min - vec2(0.0, 3.0 * h), Vec2::splat(cw));
                cover(ui, icons, art, pl.artwork.as_deref(), 14.0, s.icon(), theme);
                text_trunc(ui.painter(), pos2(card.left() + 2.0, art.bottom() + 16.0), Align2::LEFT_CENTER, &pl.title, font(14.0, "semibold"), theme.text(), cw - 4.0);
                let sub = format!("{} song{}", pl.track_count, if pl.track_count == 1 { "" } else { "s" });
                text_trunc(ui.painter(), pos2(card.left() + 2.0, art.bottom() + 35.0), Align2::LEFT_CENTER, &sub, font(12.5, "regular"), theme.text_dim(), cw - 4.0);
                if resp.clicked() {
                    open = Some(pl.clone());
                }
                if resp.secondary_clicked() {
                    menu = resp.interact_pointer_pos().map(|at| (pl.clone(), at));
                }
            }
        });
        if let Some(pl) = open {
            self.sound.click();
            self.open_server_playlist(&ctx, s, pl, false);
        }
        if let Some((pl, at)) = menu {
            self.sound.click();
            self.nd_menu = Some(crate::app::NdMenu { server: s, at, pl, open_t: 0.0 });
        }
    }

    // ── Explore (YouTube Music, Liquid Glass redesign) ───────────

    #[allow(clippy::too_many_arguments)]
    fn explore_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, dt: f32, content: Rect, animating: &mut bool) {
        use crate::ytmusic::SearchFilter;
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let title_r = p.text(pos2(content.left(), 30.0), Align2::LEFT_TOP, "Explore", font(30.0, "bold"), theme.text());

        // Refresh button (spins while loading).
        let loading = self.explore.loading;
        let rc = pos2(title_r.right() + 30.0, title_r.center().y + 1.0);
        let r = icon_button(ui, icons, els, ppp, Id::new("refresh"), rc, 38.0, "rotate-cw", false, false, theme).on_hover_text("Refresh");
        if loading {
            let t = ctx.input(|i| i.time) as f32;
            ui.painter().circle_filled(rc, 13.0, theme_bg(theme));
            icons.paint_rotated(ui, "rotate-cw", rc, 17.0, theme.text(), t * 5.0);
            *animating = true;
        }
        if r.clicked() && !loading {
            self.sound.click();
            self.load_explore(&ctx);
        }

        // Glass search field + explicit Search button (leaves room for window buttons on the right).
        let sx = rc.x + 34.0;
        let go_w = 88.0;
        let sw = (content.right() - 122.0 - go_w - 10.0 - sx).clamp(200.0, 460.0);
        let sr = Rect::from_min_size(pos2(sx, 28.0), vec2(sw, 38.0));
        let prev_q = self.explore.query.clone();
        let search_id = Id::new("yt_explore_search");
        let mut q = std::mem::take(&mut self.explore.query);
        let sresp = search_field(ui, icons, els, ppp, search_id, sr, &mut q, "Search songs, artists, albums or paste a link…", theme);
        // NOTE: egui TextEdit::singleline loses focus on Enter, so check both lost_focus and has_focus!
        let enter_pressed = (sresp.lost_focus() || sresp.has_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let go_r = Rect::from_min_size(pos2(sr.right() + 10.0, 28.0), vec2(go_w, 38.0));
        let go_clicked = pill(ui, icons, els, ppp, Id::new("yt_search_go"), go_r, "Search", None, !q.trim().is_empty(), false, theme).clicked();
        let changed = q != prev_q;
        let cleared = !prev_q.trim().is_empty() && q.trim().is_empty();
        self.explore.query = q;

        if enter_pressed || go_clicked {
            self.explore.query_edited_at = None;
            if !self.explore.query.trim().is_empty() {
                self.sound.click();
                self.search_youtube(&ctx);
            }
        } else if cleared {
            self.explore.query_edited_at = None;
            self.explore.last_query.clear();
            self.explore.search_results = None;
            self.explore.search_error = None;
            self.explore.searching = false;
        } else if changed {
            let trimmed = self.explore.query.trim();
            if trimmed.len() >= 2 && !trimmed.starts_with("http") {
                self.explore.query_edited_at = Some(self.time);
            } else {
                self.explore.query_edited_at = None;
            }
        }

        // Debounced live search: triggers 0.45s after typing pauses.
        if let Some(t0) = self.explore.query_edited_at {
            let elapsed = self.time - t0;
            if elapsed >= 0.45 {
                self.explore.query_edited_at = None;
                if self.explore.query.trim() != self.explore.last_query.trim() && !self.explore.query.trim().is_empty() {
                    self.search_youtube(&ctx);
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(60));
            }
        }

        let in_search = !self.explore.last_query.is_empty() || self.explore.searching;
        if in_search {
            // Filter pills: All | Songs | Albums | Artists | Playlists.
            let labels: Vec<String> = SearchFilter::ALL.iter().map(|f| f.label().to_string()).collect();
            let picked = SearchFilter::ALL.iter().position(|f| *f == self.explore.filter).unwrap_or(0);
            if let Some(i) = crate::soundpage::segmented(ui, els, ppp, Id::new("yt_search_filter"), pos2(content.left(), 80.0), &labels, picked, 84.0, theme) {
                self.sound.click();
                self.explore.filter = SearchFilter::ALL[i];
                if !self.explore.last_query.is_empty() {
                    self.explore.query = self.explore.last_query.clone();
                    self.search_youtube(&ctx);
                }
            }
            let back_r = Rect::from_min_size(pos2(content.right() - 134.0, 80.0), vec2(134.0, 38.0));
            if pill(ui, icons, els, ppp, Id::new("yt_search_clear"), back_r, "Back to Explore", None, false, false, theme).clicked() {
                self.sound.click();
                self.explore.query.clear();
                self.explore.last_query.clear();
                self.explore.query_edited_at = None;
                self.explore.search_results = None;
                self.explore.search_error = None;
                self.explore.searching = false;
                return;
            }
            self.explore_search_body(ui, icons, els, ppp, dt, content, animating);
            return;
        }

        // Default Browse / Discover view.
        if !self.explore.loaded && !loading {
            self.load_explore(&ctx);
        }
        let area = Rect::from_min_max(pos2(content.left() - 14.0, 78.0), pos2(content.right() + 8.0, content.bottom()));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        child.set_clip_rect(area);
        let from = els.len();
        let height = self.explore.height.max(700.0);
        let mut used = 0.0;
        let error = self.explore.error.clone();
        let charts = self.explore.charts.clone();
        let albums = self.explore.albums.clone();
        let playlists = self.explore.playlists.clone();
        let acct_pls = self.explore.account_playlists.clone();
        let current = self.current_track().map(|t| t.id);
        let liked_ids: Vec<String> = self.lib.liked().tracks.iter().map(|t| t.id.clone()).collect();
        let blocked = self.overlay_open();
        let feat_idx = if charts.is_empty() { 0 } else { self.explore.featured_idx % charts.len().min(6) };

        let mut play_charts: Option<usize> = None;
        let mut set_feat: Option<usize> = None;
        let mut pick_vibe: Option<&'static str> = None;
        let mut dl_track: Option<(Track, egui::Pos2)> = None;
        let mut radio_track: Option<Track> = None;
        let mut like_track: Option<Track> = None;
        let mut open_artist_name: Option<String> = None;
        let mut open_album: Option<crate::youtube::YtAlbumCard> = None;
        let mut open_pl: Option<crate::youtube::RemotePlaylist> = None;

        const VIBES: [(&str, &str); 9] = [
            ("Hip-Hop", "Hip-Hop Top Hits"),
            ("Pop", "Pop Hits"),
            ("Electronic", "Electronic Dance Hits"),
            ("Chill", "Chill Lo-Fi Vibes"),
            ("Rock", "Rock Classics & Hits"),
            ("R&B", "R&B Soul Hits"),
            ("Workout", "Workout Energy Mix"),
            ("Focus", "Focus Instrumental Music"),
            ("Late Night", "Late Night Drive Music"),
        ];

        egui::ScrollArea::vertical().id_salt("yt_explore_scroll").auto_shrink([false, false]).show(&mut child, |ui| {
            let (all, _) = ui.allocate_exact_size(vec2(area.width() - 14.0, height.max(area.height() - 8.0)), Sense::hover());
            let x = all.left() + 14.0;
            let w = content.width();
            let mut y = all.top() + 8.0;

            // 1. Mood & Genre quick vibe pills.
            let mut vx = x;
            for (k, (label, query)) in VIBES.iter().enumerate() {
                let tw = ui.painter().layout_no_wrap((*label).to_string(), font(12.5, "semibold"), theme.text()).size().x + 28.0;
                if vx + tw > x + w {
                    break;
                }
                let vr = Rect::from_min_size(pos2(vx, y), vec2(tw, 32.0));
                if pill(ui, icons, els, ppp, Id::new(("yt_vibe", k)), vr, label, None, false, false, theme).clicked() {
                    pick_vibe = Some(*query);
                }
                vx += tw + 8.0;
            }
            y += 46.0;

            // 2. Editorial Spotlight Hero Banner (with live hover video preview + Quick Picks).
            if let Some(hero_track) = charts.get(feat_idx) {
                let hero_h = 224.0;
                let hero = Rect::from_min_size(pos2(x, y), vec2(w, hero_h));
                els.push(El::rect(hero, ppp, 28.0, 1.0, 12.0, Kind::Glass, 0.0, 0.0));

                let show_picks = w >= 800.0 && charts.len() > 2;
                let picks_w = if show_picks { 270.0 } else { 0.0 };
                let left_w = w - picks_w;

                // 16:9 Music Video / Cover Preview Stage on the left.
                let vid_h = hero_h - 36.0;
                let vid_w = (vid_h * 16.0 / 9.0).min(left_w * 0.48).max(210.0);
                let stage = Rect::from_min_size(pos2(hero.left() + 20.0, hero.top() + 18.0), vec2(vid_w, vid_h));
                let vid_id = hero_track.youtube_id();
                let (clicked_stage, dl_stage) = paint_video_preview(
                    ui,
                    icons,
                    stage,
                    Id::new(("yt_hero_stage", feat_idx)),
                    vid_id,
                    hero_track.artwork.as_deref(),
                    "SPOTLIGHT",
                    blocked,
                    theme,
                    animating,
                );
                if clicked_stage {
                    play_charts = Some(feat_idx);
                }
                if let Some(at) = dl_stage {
                    dl_track = Some((hero_track.clone(), at));
                }

                // Editorial details + Play / Radio / Download controls.
                let tx = stage.right() + 22.0;
                let tw = (hero.left() + left_w - 20.0 - tx).max(120.0);
                ui.painter().text(pos2(tx, hero.top() + 34.0), Align2::LEFT_CENTER, "TRENDING ON YOUTUBE MUSIC", font(11.0, "bold"), theme.accent());
                text_trunc(ui.painter(), pos2(tx, hero.top() + 68.0), Align2::LEFT_CENTER, &hero_track.title, font(23.0, "bold"), theme.text(), tw);
                let (who, _) = crate::widgets::artist_links(
                    ui,
                    Id::new(("yt_hero_art", feat_idx)),
                    pos2(tx, hero.top() + 100.0),
                    &hero_track.artist,
                    "",
                    font(14.0, "semibold"),
                    theme.text_dim(),
                    theme.text(),
                    tw,
                );
                if let Some(name) = who.filter(|_| !blocked) {
                    open_artist_name = Some(name);
                }
                let by = hero.bottom() - 58.0;
                let play_r = Rect::from_min_size(pos2(tx, by), vec2(116.0, 38.0));
                if crate::widgets::primary(ui, icons, Id::new("yt_hero_play"), play_r, "Play now", Some("play"), theme).clicked() {
                    play_charts = Some(feat_idx);
                }
                let rad_r = Rect::from_min_size(pos2(play_r.right() + 10.0, by), vec2(104.0, 38.0));
                if rad_r.right() <= hero.left() + left_w - 16.0 {
                    if pill(ui, icons, els, ppp, Id::new("yt_hero_radio"), rad_r, "Radio", Some("radio"), false, true, theme).clicked() {
                        radio_track = Some(hero_track.clone());
                    }
                }
                let dc = pos2(rad_r.right() + 26.0, by + 19.0);
                if dc.x + 20.0 <= hero.left() + left_w - 8.0 {
                    if icon_button(ui, icons, els, ppp, Id::new("yt_hero_dl"), dc, 38.0, "download", true, true, theme)
                        .on_hover_text("Download to playlist or Navidrome")
                        .clicked()
                    {
                        dl_track = Some((hero_track.clone(), dc));
                    }
                }

                // Right column inside hero: Up Next quick picks.
                if show_picks {
                    let px = hero.right() - picks_w;
                    ui.painter().vline(px, hero.top() + 20.0..=hero.bottom() - 20.0, egui::Stroke::new(1.0_f32, theme.hairline().gamma_multiply(0.6)));
                    ui.painter().text(pos2(px + 18.0, hero.top() + 28.0), Align2::LEFT_CENTER, "Quick Picks", font(12.5, "bold"), theme.text_dim());
                    let mut py = hero.top() + 46.0;
                    for idx in 0..charts.len().min(4) {
                        let t = &charts[idx];
                        let pr = Rect::from_min_size(pos2(px + 10.0, py), vec2(picks_w - 22.0, 41.0));
                        let pid = Id::new(("yt_hero_pick", idx));
                        let resp = ui.interact(pr, pid, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                        let is_sel = idx == feat_idx;
                        let h = ui.ctx().animate_bool_with_time(pid.with("h"), resp.hovered() || is_sel, 0.12);
                        if h > 0.01 {
                            let c = if theme.is_light() { Color32::from_black_alpha((12.0 * h) as u8) } else { Color32::from_white_alpha((14.0 * h) as u8) };
                            ui.painter().rect_filled(pr, CornerRadius::same(10), c);
                        }
                        let cov = Rect::from_center_size(pos2(pr.left() + 20.0, pr.center().y), Vec2::splat(30.0));
                        cover(ui, icons, cov, t.artwork.as_deref(), 6.0, "disc-3", theme);
                        let ptw = pr.width() - 56.0;
                        text_trunc(ui.painter(), pos2(cov.right() + 10.0, pr.center().y - 7.0), Align2::LEFT_CENTER, &t.title, font(12.5, "semibold"), if is_sel { theme.accent() } else { theme.text() }, ptw);
                        text_trunc(ui.painter(), pos2(cov.right() + 10.0, pr.center().y + 8.0), Align2::LEFT_CENTER, &t.artist, font(11.5, "regular"), theme.text_dim(), ptw);
                        if resp.hovered() && !is_sel {
                            set_feat = Some(idx);
                        }
                        if resp.clicked() {
                            play_charts = Some(idx);
                        }
                        py += 42.0;
                    }
                }
                y = hero.bottom() + 20.0;
            }

            // 3. Trending Now — 2-column compact Liquid Glass grid (super scannable!).
            if !charts.is_empty() {
                let shown = charts.len().min(8);
                let two_col = w >= 720.0;
                let cols = if two_col { 2 } else { 1 };
                let rows_n = shown.div_ceil(cols);
                let row_h = 54.0;
                let header_h = 48.0;
                let panel_h = header_h + rows_n as f32 * row_h + 14.0;
                let panel = Rect::from_min_size(pos2(x, y), vec2(w, panel_h));
                els.push(El::rect(panel, ppp, 26.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
                let tr = text_trunc(ui.painter(), pos2(panel.left() + 22.0, panel.top() + 26.0), Align2::LEFT_CENTER, "Trending Now", font(18.0, "bold"), theme.text(), 260.0);
                ui.painter().text(pos2(tr.right() + 10.0, panel.top() + 27.0), Align2::LEFT_CENTER, "from YouTube Music", font(12.0, "regular"), theme.text_dim());

                let col_gap = 12.0;
                let inner_w = w - 24.0;
                let cw = (inner_w - col_gap * (cols as f32 - 1.0)) / cols as f32;
                for i in 0..shown {
                    let (c, r) = (i % cols, i / cols);
                    let row = Rect::from_min_size(
                        pos2(panel.left() + 12.0 + c as f32 * (cw + col_gap), panel.top() + header_h + r as f32 * row_h),
                        vec2(cw, row_h),
                    );
                    if ui.is_rect_visible(row) {
                        match draw_yt_track_row(ui, icons, row, &charts[i], i, "yt_trend", current.as_deref(), &liked_ids, blocked, theme) {
                            Some(RowAct::Play(idx)) => play_charts = Some(idx),
                            Some(RowAct::Artist(n)) => open_artist_name = Some(n),
                            Some(RowAct::Like(tr)) => like_track = Some(tr),
                            Some(RowAct::Radio(tr)) => radio_track = Some(tr),
                            Some(RowAct::Download(tr, at)) => dl_track = Some((tr, at)),
                            _ => {}
                        }
                    }
                }
                y = panel.bottom() + 20.0;
            } else if loading || error.is_some() {
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                let (mut s, mut st) = self.explore.rows.get("charts").copied().unwrap_or_default();
                let _ = card_row(ui, icons, els, ppp, dt, b, "Trending Now", "from YouTube Music", &[], &mut s, &mut st, loading, error.as_deref(), theme, animating, "yt_charts", false, false);
                y = b.bottom() + 20.0;
            }

            // 4. Your YouTube Playlists (when signed in)
            if !acct_pls.is_empty() {
                let cards: Vec<Card> = acct_pls.iter().map(|p| Card { art: p.artwork.clone(), title: p.title.clone(), sub: p.artist.clone() }).collect();
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                let (mut s, mut st) = self.explore.rows.get("acct").copied().unwrap_or_default();
                if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Your YouTube Playlists", "signed in", &cards, &mut s, &mut st, false, None, theme, animating, "yt_acct_pls", true, false) {
                    open_pl = Some(acct_pls[i].clone());
                }
                self.explore.rows.insert("acct".into(), (s, st));
                y = b.bottom() + 20.0;
            }

            // 5. New Albums & Singles
            if !albums.is_empty() || loading {
                let cards: Vec<Card> = albums
                    .iter()
                    .map(|a| Card {
                        art: a.artwork.clone(),
                        title: a.title.clone(),
                        sub: match a.year {
                            Some(yr) if !a.artist.is_empty() => format!("{} · {yr}", a.artist),
                            Some(yr) => yr.to_string(),
                            None => a.artist.clone(),
                        },
                    })
                    .collect();
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                let (mut s, mut st) = self.explore.rows.get("albums").copied().unwrap_or_default();
                if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "New Albums & Singles", "from YouTube Music", &cards, &mut s, &mut st, loading, error.as_deref(), theme, animating, "yt_albums", true, false) {
                    open_album = Some(albums[i].clone());
                }
                self.explore.rows.insert("albums".into(), (s, st));
                y = b.bottom() + 20.0;
            }

            // 6. Chart & Featured Playlists
            let cards: Vec<Card> = playlists
                .iter()
                .map(|p| Card {
                    art: p.artwork.clone(),
                    title: p.title.clone(),
                    sub: if p.track_count > 0 { format!("{} · {} songs", p.artist, p.track_count) } else { p.artist.clone() },
                })
                .collect();
            let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
            let (mut s, mut st) = self.explore.rows.get("pls").copied().unwrap_or_default();
            if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Chart Playlists", "from YouTube Music", &cards, &mut s, &mut st, loading, error.as_deref(), theme, animating, "yt_pls", true, false) {
                open_pl = Some(playlists[i].clone());
            }
            self.explore.rows.insert("pls".into(), (s, st));
            y = b.bottom() + 20.0;

            used = y - all.top();
        });
        crate::appearance::clip_els(els, from, area, ppp);
        self.explore.height = used + 12.0;

        if let Some(idx) = set_feat {
            self.explore.featured_idx = idx;
        }
        if let Some(vq) = pick_vibe {
            self.sound.click();
            self.explore.query = vq.to_string();
            self.explore.filter = SearchFilter::All;
            self.explore.query_edited_at = None;
            self.search_youtube(&ctx);
        } else if let Some(i) = play_charts {
            self.sound.click();
            self.play_list(charts, i);
        } else if let Some((t, at)) = dl_track {
            self.sound.click();
            self.open_download_popover(&ctx, at, t);
        } else if let Some(t) = radio_track {
            self.sound.click();
            self.start_yt_radio(&ctx, &t);
        } else if let Some(t) = like_track {
            self.sound.click();
            let was = self.lib.is_liked(&t);
            self.lib.toggle_like(&t);
            self.toast(if was { "Removed from Liked Music" } else { "Added to Liked Music" });
        } else if let Some(name) = open_artist_name {
            self.open_artist(&ctx, &name);
        } else if let Some(al) = open_album {
            self.sound.click();
            self.open_yt_album(&ctx, al);
        } else if let Some(pl) = open_pl {
            self.sound.click();
            self.open_yt_playlist(&ctx, pl);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn explore_search_body(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, dt: f32, content: Rect, animating: &mut bool) {
        use crate::ytmusic::{SearchFilter, SearchItem};
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let area = Rect::from_min_max(pos2(content.left() - 14.0, 128.0), pos2(content.right() + 8.0, content.bottom()));

        if self.explore.searching && self.explore.search_results.is_none() {
            *animating = true;
            ui.painter().text(pos2(content.center().x, area.top() + 70.0), Align2::CENTER_CENTER, format!("Searching YouTube Music for \u{201c}{}\u{201d}…", self.explore.last_query), font(15.0, "semibold"), theme.text());
            return;
        }
        if let Some(err) = &self.explore.search_error {
            text_trunc(ui.painter(), pos2(content.center().x, area.top() + 70.0), Align2::CENTER_CENTER, err, font(14.5, "semibold"), Color32::from_rgb(235, 90, 100), content.width() - 40.0);
            return;
        }
        let Some(res) = self.explore.search_results.clone() else { return };
        let empty = res.tracks.is_empty() && res.albums.is_empty() && res.artists.is_empty() && res.playlists.is_empty();
        if empty {
            ui.painter().text(pos2(content.center().x, area.top() + 70.0), Align2::CENTER_CENTER, format!("No results for \u{201c}{}\u{201d}", res.query), font(15.0, "semibold"), theme.text());
            return;
        }

        let current = self.current_track().map(|t| t.id);
        let liked_ids: Vec<String> = self.lib.liked().tracks.iter().map(|t| t.id.clone()).collect();
        let blocked = self.overlay_open();
        let filter = self.explore.filter;

        let mut play_tracks: Option<(Vec<Track>, usize)> = None;
        let mut open_album: Option<crate::youtube::YtAlbumCard> = None;
        let mut open_artist: Option<crate::youtube::YtArtistCard> = None;
        let mut open_artist_name: Option<String> = None;
        let mut open_pl: Option<crate::youtube::RemotePlaylist> = None;
        let mut like_track: Option<Track> = None;
        let mut radio_track: Option<Track> = None;
        let mut dl_track: Option<(Track, egui::Pos2)> = None;
        let mut switch_filter: Option<SearchFilter> = None;

        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        child.set_clip_rect(area);
        let from = els.len();
        let height = self.explore.height.max(600.0);
        let mut used = 0.0;

        egui::ScrollArea::vertical().id_salt(("yt_search_scroll", filter as u8)).auto_shrink([false, false]).show(&mut child, |ui| {
            let (all, _) = ui.allocate_exact_size(vec2(area.width() - 14.0, height.max(area.height() - 8.0)), Sense::hover());
            let x = all.left() + 14.0;
            let w = content.width();
            let mut y = all.top() + 8.0;

            match filter {
                SearchFilter::All => {
                    // ── Hero Split Row: Big Top Result Window (left) + Top Songs (right) ──
                    let split = w >= 740.0 && res.top_result.is_some();
                    let hero_h = 326.0;
                    let gap = 18.0;
                    let left_w = if split { (w * 0.43).clamp(310.0, 420.0) } else { w };
                    let right_w = if split { w - left_w - gap } else { w };

                    if let Some(top) = &res.top_result {
                        let card = Rect::from_min_size(pos2(x, y), vec2(left_w, hero_h));
                        els.push(El::rect(card, ppp, 26.0, 1.0, 11.0, Kind::Glass, 0.0, 0.0));
                        ui.painter().text(pos2(card.left() + 20.0, card.top() + 24.0), Align2::LEFT_CENTER, "Top Result", font(16.0, "bold"), theme.text());

                        let kind_badge = match top {
                            SearchItem::Track(_) => if res.preview_video_id.is_some() { "Song · Video Preview" } else { "Song" },
                            SearchItem::Artist(_) => "Artist",
                            SearchItem::Album(_) => "Album",
                            SearchItem::Playlist(_) => "Playlist",
                        };
                        ui.painter().text(pos2(card.right() - 20.0, card.top() + 24.0), Align2::RIGHT_CENTER, kind_badge, font(11.5, "semibold"), theme.accent());

                        let stage = Rect::from_min_size(pos2(card.left() + 18.0, card.top() + 44.0), vec2(left_w - 36.0, 152.0));
                        match top {
                            SearchItem::Track(t) => {
                                let preview_vid = t.youtube_id().or(res.preview_video_id.as_deref());
                                let (clicked, dl_at) = paint_video_preview(
                                    ui,
                                    icons,
                                    stage,
                                    Id::new(("yt_top_vid", &t.id)),
                                    preview_vid,
                                    t.artwork.as_deref(),
                                    "MUSIC VIDEO",
                                    blocked,
                                    theme,
                                    animating,
                                );
                                if clicked {
                                    let mut qlist = res.tracks.clone();
                                    let pos = qlist.iter().position(|x| x.id == t.id).unwrap_or_else(|| {
                                        qlist.insert(0, t.clone());
                                        0
                                    });
                                    play_tracks = Some((qlist, pos));
                                }
                                if let Some(at) = dl_at {
                                    dl_track = Some((t.clone(), at));
                                }
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 22.0), Align2::LEFT_CENTER, &t.title, font(20.0, "bold"), theme.text(), left_w - 40.0);
                                let (who, _) = crate::widgets::artist_links(
                                    ui,
                                    Id::new(("yt_top_tr_art", &t.id)),
                                    pos2(card.left() + 20.0, stage.bottom() + 46.0),
                                    &t.artist,
                                    t.album.as_deref().map(|a| format!(" · {a}")).unwrap_or_default().as_str(),
                                    font(13.0, "regular"),
                                    theme.text_dim(),
                                    theme.text(),
                                    left_w - 40.0,
                                );
                                if let Some(n) = who.filter(|_| !blocked) {
                                    open_artist_name = Some(n);
                                }
                                let by = card.bottom() - 52.0;
                                let pr = Rect::from_min_size(pos2(card.left() + 18.0, by), vec2(98.0, 36.0));
                                if crate::widgets::primary(ui, icons, Id::new("yt_top_play"), pr, "Play", Some("play"), theme).clicked() {
                                    let mut qlist = res.tracks.clone();
                                    let pos = qlist.iter().position(|x| x.id == t.id).unwrap_or_else(|| {
                                        qlist.insert(0, t.clone());
                                        0
                                    });
                                    play_tracks = Some((qlist, pos));
                                }
                                let rr = Rect::from_min_size(pos2(pr.right() + 8.0, by), vec2(92.0, 36.0));
                                if pill(ui, icons, els, ppp, Id::new("yt_top_radio"), rr, "Radio", Some("radio"), false, true, theme).clicked() {
                                    radio_track = Some(t.clone());
                                }
                                let dc = pos2(rr.right() + 24.0, by + 18.0);
                                if icon_button(ui, icons, els, ppp, Id::new("yt_top_dl"), dc, 36.0, "download", true, true, theme)
                                    .on_hover_text("Download to playlist or Navidrome")
                                    .clicked()
                                {
                                    dl_track = Some((t.clone(), dc));
                                }
                            }
                            SearchItem::Artist(a) => {
                                // Show music video preview backdrop if we found a video for this artist, with circular artist avatar overlaid!
                                if let Some(pvid) = res.preview_video_id.as_deref() {
                                    let (clicked, _) = paint_video_preview(
                                        ui,
                                        icons,
                                        stage,
                                        Id::new(("yt_top_art_vid", &a.id)),
                                        Some(pvid),
                                        a.artwork.as_deref(),
                                        "VIDEO PREVIEW",
                                        blocked,
                                        theme,
                                        animating,
                                    );
                                    if clicked {
                                        open_artist = Some(a.clone());
                                    }
                                    let av = Rect::from_min_size(pos2(stage.left() + 12.0, stage.bottom() - 62.0), Vec2::splat(52.0));
                                    ui.painter().circle_filled(av.center(), 28.0, Color32::from_black_alpha(150));
                                    cover(ui, icons, av, a.artwork.as_deref(), 26.0, "mic-vocal", theme);
                                } else {
                                    let av = Rect::from_min_size(pos2(card.left() + 20.0, card.top() + 50.0), Vec2::splat(112.0));
                                    cover(ui, icons, av, a.artwork.as_deref(), 56.0, "mic-vocal", theme);
                                }
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 22.0), Align2::LEFT_CENTER, &a.name, font(21.0, "bold"), theme.text(), left_w - 40.0);
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 46.0), Align2::LEFT_CENTER, &a.subtitle, font(13.0, "regular"), theme.text_dim(), left_w - 40.0);
                                let by = card.bottom() - 52.0;
                                let br = Rect::from_min_size(pos2(card.left() + 18.0, by), vec2(126.0, 36.0));
                                if crate::widgets::primary(ui, icons, Id::new("yt_top_open_art"), br, "Open Artist", Some("mic-vocal"), theme).clicked() {
                                    open_artist = Some(a.clone());
                                }
                                if !res.tracks.is_empty() {
                                    let pr = Rect::from_min_size(pos2(br.right() + 8.0, by), vec2(96.0, 36.0));
                                    if pill(ui, icons, els, ppp, Id::new("yt_top_art_play"), pr, "Play", Some("play"), false, true, theme).clicked() {
                                        play_tracks = Some((res.tracks.clone(), 0));
                                    }
                                }
                            }
                            SearchItem::Album(al) => {
                                let (clicked, _) = paint_video_preview(
                                    ui,
                                    icons,
                                    stage,
                                    Id::new(("yt_top_al_stage", &al.id)),
                                    res.preview_video_id.as_deref(),
                                    al.artwork.as_deref(),
                                    "ALBUM",
                                    blocked,
                                    theme,
                                    animating,
                                );
                                if clicked {
                                    open_album = Some(al.clone());
                                }
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 22.0), Align2::LEFT_CENTER, &al.title, font(20.0, "bold"), theme.text(), left_w - 40.0);
                                let sub = match al.year {
                                    Some(yr) => format!("{} · {yr}", al.artist),
                                    None => al.artist.clone(),
                                };
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 46.0), Align2::LEFT_CENTER, &sub, font(13.0, "regular"), theme.text_dim(), left_w - 40.0);
                                let by = card.bottom() - 52.0;
                                let br = Rect::from_min_size(pos2(card.left() + 18.0, by), vec2(128.0, 36.0));
                                if crate::widgets::primary(ui, icons, Id::new("yt_top_open_al"), br, "Open Album", Some("disc-3"), theme).clicked() {
                                    open_album = Some(al.clone());
                                }
                            }
                            SearchItem::Playlist(pl) => {
                                let (clicked, _) = paint_video_preview(
                                    ui,
                                    icons,
                                    stage,
                                    Id::new(("yt_top_pl_stage", &pl.id)),
                                    res.preview_video_id.as_deref(),
                                    pl.artwork.as_deref(),
                                    "PLAYLIST",
                                    blocked,
                                    theme,
                                    animating,
                                );
                                if clicked {
                                    open_pl = Some(pl.clone());
                                }
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 22.0), Align2::LEFT_CENTER, &pl.title, font(20.0, "bold"), theme.text(), left_w - 40.0);
                                text_trunc(ui.painter(), pos2(card.left() + 20.0, stage.bottom() + 46.0), Align2::LEFT_CENTER, &pl.artist, font(13.0, "regular"), theme.text_dim(), left_w - 40.0);
                                let by = card.bottom() - 52.0;
                                let br = Rect::from_min_size(pos2(card.left() + 18.0, by), vec2(138.0, 36.0));
                                if crate::widgets::primary(ui, icons, Id::new("yt_top_open_pl"), br, "Open Playlist", Some("disc-3"), theme).clicked() {
                                    open_pl = Some(pl.clone());
                                }
                            }
                        }
                        if !split {
                            y = card.bottom() + 18.0;
                        }
                    }

                    // Right side of Hero Split: Top 5 Songs.
                    if !res.tracks.is_empty() {
                        let shown_n = res.tracks.len().min(5);
                        let sx = if split { x + left_w + gap } else { x };
                        let row_h = 54.0;
                        let header_h = 44.0;
                        let panel_h = if split { hero_h } else { header_h + shown_n as f32 * row_h + 12.0 };
                        let panel = Rect::from_min_size(pos2(sx, y), vec2(right_w, panel_h));
                        els.push(El::rect(panel, ppp, 26.0, 1.0, 11.0, Kind::Glass, 0.0, 0.0));
                        ui.painter().text(pos2(panel.left() + 20.0, panel.top() + 24.0), Align2::LEFT_CENTER, "Songs", font(16.0, "bold"), theme.text());
                        if res.tracks.len() > shown_n {
                            if crate::settings::link(ui, Id::new("yt_see_all_songs"), pos2(panel.right() - 20.0, panel.top() + 24.0), Align2::RIGHT_CENTER, "See all", theme) {
                                switch_filter = Some(SearchFilter::Songs);
                            }
                        }
                        let mut ry = panel.top() + header_h;
                        for (i, t) in res.tracks.iter().take(shown_n).enumerate() {
                            let row = Rect::from_min_size(pos2(panel.left() + 10.0, ry), vec2(right_w - 20.0, row_h));
                            if ui.is_rect_visible(row) {
                                match draw_yt_track_row(ui, icons, row, t, i, "yt_sr", current.as_deref(), &liked_ids, blocked, theme) {
                                    Some(RowAct::Play(idx)) => play_tracks = Some((res.tracks.clone(), idx)),
                                    Some(RowAct::Artist(n)) => open_artist_name = Some(n),
                                    Some(RowAct::Like(tr)) => like_track = Some(tr),
                                    Some(RowAct::Radio(tr)) => radio_track = Some(tr),
                                    Some(RowAct::Download(tr, at)) => dl_track = Some((tr, at)),
                                    _ => {}
                                }
                            }
                            ry += row_h;
                        }
                        y = panel.bottom() + 20.0;
                    } else if split {
                        y += hero_h + 20.0;
                    }

                    // Horizontal Glass Shelves below the Hero Split: Artists, Albums, Playlists.
                    if !res.artists.is_empty() {
                        let cards: Vec<Card> = res.artists.iter().map(|a| Card { art: a.artwork.clone(), title: a.name.clone(), sub: a.subtitle.clone() }).collect();
                        let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                        let (mut s, mut st) = self.explore.rows.get("sr_artists").copied().unwrap_or_default();
                        if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Artists", "", &cards, &mut s, &mut st, false, None, theme, animating, "yt_sr_ar", true, false) {
                            open_artist = Some(res.artists[i].clone());
                        }
                        self.explore.rows.insert("sr_artists".into(), (s, st));
                        y = b.bottom() + 20.0;
                    }
                    if !res.albums.is_empty() {
                        let cards: Vec<Card> = res.albums.iter().map(|a| Card {
                            art: a.artwork.clone(),
                            title: a.title.clone(),
                            sub: match a.year {
                                Some(yr) if !a.artist.is_empty() => format!("{} · {yr}", a.artist),
                                Some(yr) => yr.to_string(),
                                None => a.artist.clone(),
                            },
                        }).collect();
                        let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                        let (mut s, mut st) = self.explore.rows.get("sr_albums").copied().unwrap_or_default();
                        if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Albums", "", &cards, &mut s, &mut st, false, None, theme, animating, "yt_sr_al", true, false) {
                            open_album = Some(res.albums[i].clone());
                        }
                        self.explore.rows.insert("sr_albums".into(), (s, st));
                        y = b.bottom() + 20.0;
                    }
                    if !res.playlists.is_empty() {
                        let cards: Vec<Card> = res.playlists.iter().map(|p| Card { art: p.artwork.clone(), title: p.title.clone(), sub: p.artist.clone() }).collect();
                        let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                        let (mut s, mut st) = self.explore.rows.get("sr_pls").copied().unwrap_or_default();
                        if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Playlists", "", &cards, &mut s, &mut st, false, None, theme, animating, "yt_sr_pl", true, false) {
                            open_pl = Some(res.playlists[i].clone());
                        }
                        self.explore.rows.insert("sr_pls".into(), (s, st));
                        y = b.bottom() + 20.0;
                    }
                }
                SearchFilter::Songs => {
                    if !res.tracks.is_empty() {
                        let row_h = 56.0;
                        let header_h = 46.0;
                        let panel_h = header_h + res.tracks.len() as f32 * row_h + 14.0;
                        let panel = Rect::from_min_size(pos2(x, y), vec2(w, panel_h));
                        els.push(El::rect(panel, ppp, 24.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
                        ui.painter().text(pos2(panel.left() + 22.0, panel.top() + 26.0), Align2::LEFT_CENTER, "Songs", font(18.0, "bold"), theme.text());
                        let mut ry = panel.top() + header_h;
                        for (i, t) in res.tracks.iter().enumerate() {
                            let row = Rect::from_min_size(pos2(panel.left() + 12.0, ry), vec2(w - 24.0, row_h));
                            if ui.is_rect_visible(row) {
                                match draw_yt_track_row(ui, icons, row, t, i, "yt_sr_all", current.as_deref(), &liked_ids, blocked, theme) {
                                    Some(RowAct::Play(idx)) => play_tracks = Some((res.tracks.clone(), idx)),
                                    Some(RowAct::Artist(n)) => open_artist_name = Some(n),
                                    Some(RowAct::Like(tr)) => like_track = Some(tr),
                                    Some(RowAct::Radio(tr)) => radio_track = Some(tr),
                                    Some(RowAct::Download(tr, at)) => dl_track = Some((tr, at)),
                                    _ => {}
                                }
                            }
                            ry += row_h;
                        }
                        y = panel.bottom() + 20.0;
                    }
                }
                SearchFilter::Albums => {
                    let cards: Vec<Card> = res.albums.iter().map(|a| Card {
                        art: a.artwork.clone(),
                        title: a.title.clone(),
                        sub: match a.year {
                            Some(yr) if !a.artist.is_empty() => format!("{} · {yr}", a.artist),
                            Some(yr) => yr.to_string(),
                            None => a.artist.clone(),
                        },
                    }).collect();
                    let (end, pick) = draw_card_grid(ui, icons, els, ppp, x, y, w, &cards, "yt_grid_al", "disc-3", theme);
                    y = end;
                    if let Some(i) = pick {
                        open_album = Some(res.albums[i].clone());
                    }
                }
                SearchFilter::Artists => {
                    let cards: Vec<Card> = res.artists.iter().map(|a| Card { art: a.artwork.clone(), title: a.name.clone(), sub: a.subtitle.clone() }).collect();
                    let (end, pick) = draw_card_grid(ui, icons, els, ppp, x, y, w, &cards, "yt_grid_ar", "mic-vocal", theme);
                    y = end;
                    if let Some(i) = pick {
                        open_artist = Some(res.artists[i].clone());
                    }
                }
                SearchFilter::Playlists => {
                    let cards: Vec<Card> = res.playlists.iter().map(|p| Card { art: p.artwork.clone(), title: p.title.clone(), sub: p.artist.clone() }).collect();
                    let (end, pick) = draw_card_grid(ui, icons, els, ppp, x, y, w, &cards, "yt_grid_pl", "disc-3", theme);
                    y = end;
                    if let Some(i) = pick {
                        open_pl = Some(res.playlists[i].clone());
                    }
                }
            }
            used = y - all.top();
        });
        crate::appearance::clip_els(els, from, area, ppp);
        self.explore.height = used + 12.0;

        if let Some(f) = switch_filter {
            self.sound.click();
            self.explore.filter = f;
            self.explore.query = self.explore.last_query.clone();
            self.search_youtube(&ctx);
        } else if let Some((list, i)) = play_tracks {
            self.sound.click();
            self.play_list(list, i);
        } else if let Some(al) = open_album {
            self.sound.click();
            self.open_yt_album(&ctx, al);
        } else if let Some(ar) = open_artist {
            self.sound.click();
            self.open_yt_artist(&ctx, ar.id, ar.name, ar.artwork);
        } else if let Some(name) = open_artist_name {
            self.open_artist(&ctx, &name);
        } else if let Some(pl) = open_pl {
            self.sound.click();
            self.open_yt_playlist(&ctx, pl);
        } else if let Some(t) = like_track {
            self.sound.click();
            let was = self.lib.is_liked(&t);
            self.lib.toggle_like(&t);
            self.toast(if was { "Removed from Liked Music" } else { "Added to Liked Music" });
        } else if let Some(t) = radio_track {
            self.sound.click();
            self.start_yt_radio(&ctx, &t);
        } else if let Some((t, at)) = dl_track {
            self.sound.click();
            self.open_download_popover(&ctx, at, t);
        }
    }

    /// Full YouTube Music artist page (top songs + albums + singles).
    #[allow(clippy::too_many_arguments)]
    fn yt_artist_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, dt: f32, content: Rect, animating: &mut bool) {
        let Some(v) = self.yt_artist.as_ref() else {
            self.view = View::Explore;
            return;
        };
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();

        // Back button to Explore.
        let bc = pos2(content.left() + 19.0, 28.0 + 19.0);
        if icon_button(ui, icons, els, ppp, Id::new("yt_art_back"), bc, 38.0, "chevron-left", true, false, theme).on_hover_text("Back to Explore").clicked() {
            self.sound.click();
            self.view = View::Explore;
            return;
        }

        let name = v.name.clone();
        let art_url = v.artwork.clone();
        let details = v.details.clone();
        let loading = details.is_none();
        if loading {
            *animating = true;
        }

        // Header: cover, artist name, monthly listeners, Play / Shuffle.
        let art = Rect::from_min_size(pos2(content.left() + 54.0, 28.0), Vec2::splat(120.0));
        cover(ui, icons, art, art_url.as_deref(), 60.0, "mic-vocal", theme);
        let tx = art.right() + 24.0;
        text_trunc(&p, pos2(tx, art.top() + 30.0), Align2::LEFT_CENTER, &name, font(28.0, "bold"), theme.text(), content.right() - tx - 120.0);
        let sub = match &details {
            None => "Loading from YouTube Music…".to_string(),
            Some(Ok(d)) => d.monthly_listeners.clone().unwrap_or_else(|| format!("{} songs · YouTube Music", d.tracks.len())),
            Some(Err(e)) => e.clone(),
        };
        text_trunc(&p, pos2(tx, art.top() + 62.0), Align2::LEFT_CENTER, &sub, font(13.5, "regular"), theme.text_dim(), content.right() - tx);

        let tracks = match &details {
            Some(Ok(d)) => d.tracks.clone(),
            _ => Vec::new(),
        };
        let by = art.bottom() - 38.0;
        let play_r = Rect::from_min_size(pos2(tx, by), vec2(100.0, 38.0));
        if crate::widgets::primary(ui, icons, Id::new("yt_art_play"), play_r, "Play", Some("play"), theme).clicked() && !tracks.is_empty() {
            self.sound.click();
            self.play_list(tracks.clone(), 0);
        }
        let shuf_r = Rect::from_min_size(pos2(play_r.right() + 12.0, by), vec2(122.0, 38.0));
        if pill(ui, icons, els, ppp, Id::new("yt_art_shuf"), shuf_r, "Shuffle", Some("shuffle"), false, false, theme).clicked() && !tracks.is_empty() {
            self.sound.click();
            self.shuffle_play(tracks.clone());
        }

        let Some(Ok(d)) = details else { return };
        let current = self.current_track().map(|t| t.id);
        let liked_ids: Vec<String> = self.lib.liked().tracks.iter().map(|t| t.id.clone()).collect();
        let blocked = self.overlay_open();

        let area = Rect::from_min_max(pos2(content.left() - 14.0, art.bottom() + 18.0), pos2(content.right() + 8.0, content.bottom()));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        child.set_clip_rect(area);
        let from = els.len();
        let height = self.yt_artist.as_ref().map(|a| a.height).unwrap_or(700.0);
        let mut used = 0.0;

        let mut play_idx: Option<usize> = None;
        let mut open_album: Option<crate::youtube::YtAlbumCard> = None;
        let mut open_artist_name: Option<String> = None;
        let mut like_track: Option<Track> = None;
        let mut radio_track: Option<Track> = None;
        let mut dl_track: Option<(Track, egui::Pos2)> = None;

        egui::ScrollArea::vertical().id_salt(("yt_art_scroll", &d.id)).auto_shrink([false, false]).show(&mut child, |ui| {
            let (all, _) = ui.allocate_exact_size(vec2(area.width() - 14.0, height.max(area.height() - 8.0)), Sense::hover());
            let x = all.left() + 14.0;
            let w = content.width();
            let mut y = all.top() + 8.0;

            if !d.tracks.is_empty() {
                let row_h = 54.0;
                let header_h = 46.0;
                let panel_h = header_h + d.tracks.len() as f32 * row_h + 12.0;
                let panel = Rect::from_min_size(pos2(x, y), vec2(w, panel_h));
                els.push(El::rect(panel, ppp, 24.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
                ui.painter().text(pos2(panel.left() + 22.0, panel.top() + 26.0), Align2::LEFT_CENTER, "Top Songs", font(18.0, "bold"), theme.text());
                let mut ry = panel.top() + header_h;
                for (i, t) in d.tracks.iter().enumerate() {
                    let row = Rect::from_min_size(pos2(panel.left() + 12.0, ry), vec2(w - 24.0, row_h));
                    if ui.is_rect_visible(row) {
                        match draw_yt_track_row(ui, icons, row, t, i, "yt_art", current.as_deref(), &liked_ids, blocked, theme) {
                            Some(RowAct::Play(idx)) => play_idx = Some(idx),
                            Some(RowAct::Artist(n)) => open_artist_name = Some(n),
                            Some(RowAct::Like(tr)) => like_track = Some(tr),
                            Some(RowAct::Radio(tr)) => radio_track = Some(tr),
                            Some(RowAct::Download(tr, at)) => dl_track = Some((tr, at)),
                            _ => {}
                        }
                    }
                    ry += row_h;
                }
                y = panel.bottom() + 20.0;
            }

            if !d.albums.is_empty() {
                let cards: Vec<Card> = d.albums.iter().map(|a| Card {
                    art: a.artwork.clone(),
                    title: a.title.clone(),
                    sub: a.year.map(|yr| yr.to_string()).unwrap_or_else(|| a.artist.clone()),
                }).collect();
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                let (mut s, mut st) = self.yt_artist.as_ref().and_then(|a| a.rows.get("al").copied()).unwrap_or_default();
                if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Albums", "", &cards, &mut s, &mut st, false, None, theme, animating, "yt_art_al", true, false) {
                    open_album = Some(d.albums[i].clone());
                }
                if let Some(va) = self.yt_artist.as_mut() {
                    va.rows.insert("al".into(), (s, st));
                }
                y = b.bottom() + 20.0;
            }

            if !d.singles.is_empty() {
                let cards: Vec<Card> = d.singles.iter().map(|a| Card {
                    art: a.artwork.clone(),
                    title: a.title.clone(),
                    sub: a.year.map(|yr| yr.to_string()).unwrap_or_else(|| a.artist.clone()),
                }).collect();
                let b = Rect::from_min_size(pos2(x, y), vec2(w, 236.0));
                let (mut s, mut st) = self.yt_artist.as_ref().and_then(|a| a.rows.get("sg").copied()).unwrap_or_default();
                if let Some(i) = card_row(ui, icons, els, ppp, dt, b, "Singles & EPs", "", &cards, &mut s, &mut st, false, None, theme, animating, "yt_art_sg", true, false) {
                    open_album = Some(d.singles[i].clone());
                }
                if let Some(va) = self.yt_artist.as_mut() {
                    va.rows.insert("sg".into(), (s, st));
                }
                y = b.bottom() + 20.0;
            }
            used = y - all.top();
        });
        crate::appearance::clip_els(els, from, area, ppp);
        if let Some(va) = self.yt_artist.as_mut() {
            va.height = used + 12.0;
        }

        if let Some(i) = play_idx {
            self.sound.click();
            self.play_list(d.tracks, i);
        } else if let Some(al) = open_album {
            self.sound.click();
            self.open_yt_album(&ctx, al);
        } else if let Some(n) = open_artist_name {
            self.open_artist(&ctx, &n);
        } else if let Some(t) = like_track {
            self.sound.click();
            let was = self.lib.is_liked(&t);
            self.lib.toggle_like(&t);
            self.toast(if was { "Removed from Liked Music" } else { "Added to Liked Music" });
        } else if let Some(t) = radio_track {
            self.sound.click();
            self.start_yt_radio(&ctx, &t);
        } else if let Some((t, at)) = dl_track {
            self.sound.click();
            self.open_download_popover(&ctx, at, t);
        }
    }

    // ── Playlists ──────────────────────────────────────────────────

    fn local_playlist_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, content: Rect, id: &str) {
        let (kind, title, header, tracks) = if id == DOWNLOADED_ID {
            (PlKind::Downloaded, "Downloaded Music".to_string(), Header::Local(Cover::Preset("download".into())), self.lib.downloaded.clone())
        } else if let Some(p) = self.lib.playlists.iter().find(|p| p.id == id) {
            let k = if id == LIKED_ID { PlKind::Liked } else { PlKind::User(id.to_string()) };
            (k, p.name.clone(), Header::Local(p.cover.clone()), p.tracks.clone())
        } else {
            self.view = self.home_view();
            return;
        };
        let sub = format!("{} song{}", tracks.len(), if tracks.len() == 1 { "" } else { "s" });
        self.playlist_page(ui, icons, els, ppp, content, kind, &title, &sub, header, &tracks, false, None, None, None);
    }

    /// Every song by or with an artist, under each other.
    fn artist_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, content: Rect, animating: &mut bool) {
        let Some(a) = self.artist.as_ref() else {
            self.view = self.home_view();
            return;
        };
        let name = a.name.clone();
        let (tracks, loading) = a.tracks();
        if loading {
            *animating = true;
        }
        let count = format!("{} song{}", tracks.len(), if tracks.len() == 1 { "" } else { "s" });
        let sub = if loading { format!("Showing songs from {name} · looking on your server…") } else { format!("Showing songs from {name} · {count}") };
        let error = if !loading && tracks.is_empty() { Some(format!("No songs from {name} in your music")) } else { None };
        let art = tracks.iter().find_map(|t| t.artwork.clone());
        self.playlist_page(ui, icons, els, ppp, content, PlKind::Remote, &name, &sub, Header::Url(art), &tracks, loading && tracks.is_empty(), error, None, None);
    }

    fn yt_playlist_page(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, content: Rect, animating: &mut bool) {
        let Some(v) = self.remote.as_ref() else {
            self.view = self.home_view();
            return;
        };
        let pl = v.pl.clone();
        let server = v.server;
        let back = match server {
            Some(s) if !v.linked => Some(BackTo::Server(s)),
            Some(_) => None,
            None => Some(BackTo::Explore),
        };
        let (tracks, loading, error) = match &v.tracks {
            None => (Vec::new(), true, None),
            Some(Ok(t)) => (t.clone(), false, None),
            Some(Err(e)) => (Vec::new(), false, Some(e.clone())),
        };
        if loading {
            *animating = true;
        }
        let src = server.map_or("YouTube Music", |s| s.name());
        let sub = if pl.track_count > 0 { format!("by {} · {} songs · {src}", pl.artist, pl.track_count) } else { format!("by {} · {src}", pl.artist) };
        self.playlist_page(ui, icons, els, ppp, content, PlKind::Remote, &pl.title, &sub, Header::Url(pl.artwork.clone()), &tracks, loading, error, pl.permalink.clone(), back);
    }

    #[allow(clippy::too_many_arguments)]
    fn playlist_page(
        &mut self,
        ui: &mut Ui,
        icons: &mut Icons,
        els: &mut Vec<El>,
        ppp: f32,
        content: Rect,
        kind: PlKind,
        title: &str,
        sub: &str,
        header: Header,
        tracks: &[Track],
        loading: bool,
        error: Option<String>,
        link: Option<String>,
        back: Option<BackTo>,
    ) {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();

        // Back button (to server playlists or Explore).
        if let Some(dest) = back {
            let c = pos2(content.left() + 19.0, 28.0 + 19.0);
            let tip = match dest {
                BackTo::Server(s) => format!("Back to {}", s.name()),
                BackTo::Explore => "Back to Explore".to_string(),
            };
            if icon_button(ui, icons, els, ppp, Id::new("pl_back"), c, 38.0, "chevron-left", true, false, theme).on_hover_text(tip).clicked() {
                self.sound.click();
                self.view = match dest {
                    BackTo::Server(s) => View::Server(s),
                    BackTo::Explore => View::Explore,
                };
                return;
            }
        }

        // Header: cover, name, count, actions.
        let art = Rect::from_min_size(pos2(content.left() + if back.is_some() { 54.0 } else { 0.0 }, 28.0), Vec2::splat(120.0));
        match &header {
            Header::Local(c) => playlist_cover(ui, icons, art, c, 10.0, theme),
            Header::Url(u) => cover(ui, icons, art, u.as_deref(), 10.0, "disc-3", theme),
        }
        let tx = art.right() + 24.0;
        text_trunc(&p, pos2(tx, art.top() + 30.0), Align2::LEFT_CENTER, title, font(28.0, "bold"), theme.text(), content.right() - tx);
        text_trunc(&p, pos2(tx, art.top() + 62.0), Align2::LEFT_CENTER, sub, font(13.5, "regular"), theme.text_dim(), content.right() - tx);

        let mut bx = tx;
        let by = art.bottom() - 38.0;
        let play_r = Rect::from_min_size(pos2(bx, by), vec2(100.0, 38.0));
        if crate::widgets::primary(ui, icons, Id::new("pl_play"), play_r, "Play", Some("play"), theme).clicked() && !tracks.is_empty() {
            self.sound.click();
            self.play_list(tracks.to_vec(), 0);
        }
        bx = play_r.right() + 12.0;
        let shuf_r = Rect::from_min_size(pos2(bx, by), vec2(122.0, 38.0));
        if pill(ui, icons, els, ppp, Id::new("pl_shuffle"), shuf_r, "Shuffle", Some("shuffle"), false, false, theme).on_hover_text("Play in random order").clicked() && !tracks.is_empty() {
            self.sound.click();
            self.shuffle_play(tracks.to_vec());
        }
        bx = shuf_r.right() + 12.0;
        let mut end = bx;
        match &kind {
            PlKind::User(id) => {
                let c = pos2(bx + 19.0, by + 19.0);
                end = bx + 38.0;
                if icon_button(ui, icons, els, ppp, Id::new("pl_delete"), c, 38.0, "trash", true, false, theme).on_hover_text("Delete playlist").clicked() {
                    self.sound.click();
                    let name = title.to_string();
                    self.lib.delete(id);
                    self.view = self.home_view();
                    self.toast(format!("Deleted {name}"));
                    return;
                }
            }
            PlKind::Downloaded => {
                let r = Rect::from_min_size(pos2(bx, by), vec2(140.0, 38.0));
                end = r.right();
                if pill(ui, icons, els, ppp, Id::new("pl_folder"), r, "Open folder", None, false, false, theme).clicked() {
                    self.sound.click();
                    crate::win::open(downloads_dir().as_os_str());
                }
            }
            PlKind::Remote => {
                if let Some(url) = &link {
                    let r = Rect::from_min_size(pos2(bx, by), vec2(176.0, 38.0));
                    end = r.right();
                    if pill(ui, icons, els, ppp, Id::new("pl_link"), r, "Open on YouTube", Some("external-link"), false, false, theme).clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                }
            }
            PlKind::Liked => {}
        }

        // Search (finds songs by title, artist or album).
        if self.pl_search.0 != title {
            // Debug: STARLITE_SEARCH=<text> starts with that typed in.
            self.pl_search = (title.to_string(), std::env::var("STARLITE_SEARCH").unwrap_or_default());
        }
        if !tracks.is_empty() {
            let sw = (content.right() - end - 24.0).min(280.0);
            if sw >= 150.0 {
                let r = Rect::from_min_size(pos2(content.right() - sw, by), vec2(sw, 38.0));
                let mut q = std::mem::take(&mut self.pl_search.1);
                search_field(ui, icons, els, ppp, Id::new("pl_search"), r, &mut q, "Search songs", theme);
                self.pl_search.1 = q;
            }
        }
        let query = self.pl_search.1.trim().to_string();
        let shown = filter_tracks(tracks, &query);
        let no_match = !tracks.is_empty() && shown.is_empty();

        // CD shelf instead of the list (Settings → Appearance).
        if self.shelf.prefs.enabled && !tracks.is_empty() {
            let area = Rect::from_min_max(pos2(content.left(), art.bottom() + 16.0), content.max);
            if no_match {
                p.text(pos2(area.center().x, area.top() + 80.0), Align2::CENTER_CENTER, format!("No songs match \u{201c}{query}\u{201d}"), font(15.0, "semibold"), theme.text());
                return;
            }
            let dt = ctx.input(|i| i.stable_dt);
            let mut anim = false;
            let key = format!("{title}|{}|{query}", tracks.len());
            let found: Vec<Track> = shown.iter().map(|&i| tracks[i].clone()).collect();
            if let Some(j) = self.shelf_view(ui, area, content, &found, &key, dt, &mut anim) {
                self.sound.click();
                self.shelf.played(ctx.input(|i| i.pointer.hover_pos()));
                // Play the whole playlist from that song.
                self.play_list(tracks.to_vec(), shown[j]);
            }
            if anim {
                ctx.request_repaint_after(std::time::Duration::from_micros(1));
            }
            return;
        }

        // The song list, straight on the page.
        let list = Rect::from_min_max(pos2(content.left(), art.bottom() + 24.0), pos2(content.right(), content.bottom().max(art.bottom() + 150.0)));

        if tracks.is_empty() {
            let (msg, sub2) = if loading {
                ("Loading…", "")
            } else if let Some(e) = &error {
                (e.as_str(), "")
            } else {
                match kind {
                    PlKind::Liked => ("No liked songs yet", "Tap the heart in the player to add songs here."),
                    PlKind::Downloaded => ("No downloaded songs", "Put MP3, FLAC, WAV, OGG or M4A files in the Downloaded songs folder."),
                    PlKind::User(_) => ("This playlist is empty", "Add songs with the + button in the player."),
                    PlKind::Remote => ("No playable songs in this playlist", ""),
                }
            };
            p.text(pos2(list.center().x, list.top() + 60.0), Align2::CENTER_CENTER, msg, font(15.0, "semibold"), theme.text());
            if !sub2.is_empty() {
                p.text(pos2(list.center().x, list.top() + 84.0), Align2::CENTER_CENTER, sub2, font(13.0, "regular"), theme.text_dim());
            }
            return;
        }
        if no_match {
            p.text(pos2(list.center().x, list.top() + 60.0), Align2::CENTER_CENTER, format!("No songs match \u{201c}{query}\u{201d}"), font(15.0, "semibold"), theme.text());
            p.text(pos2(list.center().x, list.top() + 84.0), Align2::CENTER_CENTER, "Search looks at song names, artists and albums.", font(13.0, "regular"), theme.text_dim());
            return;
        }

        let current = self.current_track().map(|t| t.id);
        let can_remove = matches!(kind, PlKind::User(_) | PlKind::Liked);
        let pl_id = match &kind {
            PlKind::User(id) => Some(id.clone()),
            PlKind::Liked => Some(LIKED_ID.to_string()),
            _ => None,
        };
        let liked_ids: Vec<String> = self.lib.liked().tracks.iter().map(|t| t.id.clone()).collect();
        let mut acts: Vec<RowAct> = Vec::new();
        let blocked = self.overlay_open();
        let ((row_h, cov), numbers, album_on) = (self.look.rows.sizes(), self.look.show_numbers, self.look.show_album);
        // Column names, and a line under them.
        let text_x = if numbers { 46.0 } else { 14.0 } + cov + 14.0;
        // The album gets its own column when there's room for it.
        let album_col = album_on && list.width() >= 640.0 && tracks.iter().any(|t| t.album.as_deref().is_some_and(|a| !a.is_empty()));
        let album_x = (list.width() * 0.56).max(text_x + 220.0);
        {
            let hy = list.top() + 12.0;
            let (f, c) = (font(12.0, "regular"), theme.text_dim());
            if numbers {
                p.text(pos2(list.left() + 24.0, hy), Align2::CENTER_CENTER, "#", f.clone(), c);
            }
            p.text(pos2(list.left() + text_x, hy), Align2::LEFT_CENTER, "Title", f.clone(), c);
            if album_col {
                p.text(pos2(list.left() + album_x, hy), Align2::LEFT_CENTER, "Album", f.clone(), c);
            }
            p.text(pos2(list.right() - 16.0, hy), Align2::RIGHT_CENTER, "Time", f, c);
            p.hline(list.left() + 8.0..=list.right() - 8.0, list.top() + 28.0, egui::Stroke::new(1.0_f32, theme.hairline().gamma_multiply(0.7)));
        }
        let inner = Rect::from_min_max(pos2(list.left(), list.top() + 34.0), list.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.set_clip_rect(inner);
        egui::ScrollArea::vertical()
            .id_salt(("pl_scroll", title))
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let w = ui.available_width();
                for &i in &shown {
                    let t = &tracks[i];
                    let (row, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
                    let hovered = resp.contains_pointer() && !blocked;
                    let rp = ui.painter();
                    let ha = ui.ctx().animate_bool_with_time(Id::new(("row_h", title, i)), hovered, 0.12);
                    if ha > 0.0 {
                        let c = if theme.is_light() { Color32::from_black_alpha((10.0 * ha) as u8) } else { Color32::from_white_alpha((12.0 * ha) as u8) };
                        rp.rect_filled(row, CornerRadius::same(8), c);
                    }
                    let is_cur = current.as_deref() == Some(t.id.as_str());
                    let cy = row.center().y;
                    if numbers {
                        rp.text(pos2(row.left() + 24.0, cy), Align2::CENTER_CENTER, format!("{}", i + 1), font(12.5, "regular"), if is_cur { theme.accent() } else { theme.text_dim() });
                    }
                    let art = Rect::from_center_size(pos2(row.left() + if numbers { 46.0 } else { 14.0 } + cov * 0.5, cy), Vec2::splat(cov));
                    cover(ui, icons, art, t.artwork.as_deref(), 8.0, "disc-3", theme);
                    let tx = art.right() + 14.0;
                    let right_pad = 150.0;
                    let tw = if album_col { album_x - (tx - row.left()) - 24.0 } else { (row.right() - right_pad - tx).max(40.0) };
                    let rp = ui.painter();
                    text_trunc(rp, pos2(tx, cy - 9.0), Align2::LEFT_CENTER, &t.title, font(14.0, "regular"), if is_cur { theme.accent() } else { theme.text() }, tw);
                    let mut suffix = t.source_name().map(|s| format!(" · {s}")).unwrap_or_default();
                    if let Some(album) = t.album.as_deref().filter(|a| album_on && !a.is_empty()) {
                        if album_col {
                            text_trunc(rp, pos2(row.left() + album_x, cy), Align2::LEFT_CENTER, album, font(13.0, "regular"), theme.text_dim(), (row.right() - right_pad - row.left() - album_x).max(40.0));
                        } else {
                            suffix = format!("{suffix} · {album}");
                        }
                    }
                    // Each artist's name opens their songs.
                    let (who, name_rects) = crate::widgets::artist_links(ui, Id::new(("row_artist", title, i)), pos2(tx, cy + 10.0), &t.artist, &suffix, font(12.5, "regular"), theme.text_dim(), theme.text(), tw);
                    if let Some(name) = who.filter(|_| !blocked) {
                        acts.push(RowAct::Artist(name));
                    }
                    rp.text(pos2(row.right() - 16.0, cy), Align2::RIGHT_CENTER, fmt_duration(t.duration_ms), font(12.5, "regular"), theme.text_dim());

                    // Hover actions: download, radio (YouTube), like, remove.
                    let liked = liked_ids.contains(&t.id);
                    let mut over_action = name_rects.iter().any(|r| ui.rect_contains_pointer(r.expand2(vec2(1.0, 2.0))));
                    let mut ax = row.right() - 74.0;
                    if hovered || liked {
                        let hc = pos2(ax, cy);
                        let hr = ui.interact(Rect::from_center_size(hc, Vec2::splat(30.0)), Id::new(("row_like", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                        over_action |= hr.hovered();
                        icons.paint(ui, if liked { "heart-fill" } else { "heart" }, hc, 16.0, if liked { theme.accent() } else { theme.text_dim() });
                        if hr.on_hover_text(if liked { "Remove from Liked Music" } else { "Add to Liked Music" }).clicked() {
                            acts.push(RowAct::Like(t.clone()));
                        }
                    }
                    ax -= 32.0;
                    if hovered {
                        let dc = pos2(ax, cy);
                        let dr = ui.interact(Rect::from_center_size(dc, Vec2::splat(30.0)), Id::new(("row_dl", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                        over_action |= dr.hovered();
                        icons.paint(ui, "download", dc, 15.0, if dr.hovered() { theme.text() } else { theme.text_dim() });
                        if dr.on_hover_text("Download to playlist or Navidrome").clicked() {
                            acts.push(RowAct::Download(t.clone(), dc));
                        }
                        ax -= 30.0;
                        if t.youtube_id().is_some() {
                            let rc = pos2(ax, cy);
                            let rr = ui.interact(Rect::from_center_size(rc, Vec2::splat(30.0)), Id::new(("row_radio", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                            over_action |= rr.hovered();
                            icons.paint(ui, "radio", rc, 15.0, if rr.hovered() { theme.text() } else { theme.text_dim() });
                            if rr.on_hover_text("Start YouTube Music radio").clicked() {
                                acts.push(RowAct::Radio(t.clone()));
                            }
                            ax -= 30.0;
                        }
                    }
                    if hovered && can_remove {
                        let xc = pos2(ax, cy);
                        let xr = ui.interact(Rect::from_center_size(xc, Vec2::splat(30.0)), Id::new(("row_rm", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                        over_action |= xr.hovered();
                        icons.paint(ui, "x", xc, 16.0, theme.text_dim());
                        if xr.on_hover_text("Remove from this playlist").clicked() {
                            acts.push(RowAct::Remove(t.id.clone()));
                        }
                    }
                    if resp.clicked() && !over_action {
                        acts.push(RowAct::Play(i));
                    }
                    if hovered {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
            });

        if blocked {
            acts.clear();
        }
        for a in acts {
            self.sound.click();
            match a {
                RowAct::Play(i) => self.play_list(tracks.to_vec(), i),
                RowAct::Artist(name) => {
                    self.open_artist(&ctx, &name);
                    return;
                }
                RowAct::Like(t) => {
                    let was = self.lib.is_liked(&t);
                    self.lib.toggle_like(&t);
                    self.toast(if was { "Removed from Liked Music" } else { "Added to Liked Music" });
                }
                RowAct::Remove(tid) => {
                    if let Some(id) = &pl_id {
                        self.lib.remove_from(id, &tid);
                    }
                }
                RowAct::Radio(t) => self.start_yt_radio(&ctx, &t),
                RowAct::Download(t, at) => self.open_download_popover(&ctx, at, t),
            }
        }
    }

    /// Discord Rich Presence: on / off, the Application ID, what to show.
    #[allow(clippy::too_many_arguments)]
    pub fn discord_settings(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, x0: f32, top: f32, content: Rect) {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let w = content.width().min(700.0);
        let mut changed = false;

        let status = self.discord.status();
        let mut on = self.dprefs.enabled;
        let sub = if status.is_empty() { "Shows the song you're playing on your Discord profile".to_string() } else { status };
        if toggle_row(ui, Rect::from_min_size(pos2(x0, top), vec2(w.min(520.0), 52.0)), Id::new("dc_on"), "Discord status", Some(&sub), &mut on, theme) {
            self.dprefs.enabled = on;
            changed = true;
        }

        // Application ID + help.
        let y = top + 66.0;
        p.text(pos2(x0, y), Align2::LEFT_TOP, "Discord Application ID", font(13.0, "semibold"), theme.text_dim());
        let fr = Rect::from_min_size(pos2(x0, y + 22.0), vec2(250.0, 38.0));
        let resp = field(ui, els, ppp, fr, &mut self.dc_id_input, "e.g. 1234567890123456789", false, false, theme);
        if resp.changed() {
            let id: String = self.dc_id_input.chars().filter(|c| c.is_ascii_digit()).collect();
            if id != self.dprefs.app_id {
                self.dprefs.app_id = id;
                changed = true;
            }
        }
        let r1 = Rect::from_min_size(pos2(fr.right() + 12.0, fr.top()), vec2(176.0, 38.0));
        if pill(ui, icons, els, ppp, Id::new("dc_portal"), r1, "Developer Portal", Some("external-link"), false, false, theme).clicked() {
            ctx.open_url(egui::OpenUrl::new_tab("https://discord.com/developers/applications"));
        }
        let r2 = Rect::from_min_size(pos2(r1.right() + 10.0, fr.top()), vec2(150.0, 38.0));
        if r2.right() <= content.right() && pill(ui, icons, els, ppp, Id::new("dc_icon"), r2, "Save icon…", Some("download"), false, false, theme).on_hover_text("The white Starlite icon to upload as the art asset").clicked() {
            self.sound.click();
            if let Some(path) = rfd::FileDialog::new().set_file_name("starlite.png").add_filter("PNG", &["png"]).save_file() {
                match std::fs::write(&path, crate::logo::WHITE_PNG) {
                    Ok(()) => self.toast("Saved the Starlite icon"),
                    Err(e) => self.toast(format!("Couldn't save: {e}")),
                }
            }
        }
        let help = format!(
            "Create an application named \"Starlite\" in the Developer Portal and paste its Application ID here. Under Rich Presence → Art Assets, upload the Starlite icon with the name \"{}\".",
            crate::discord::ICON_ASSET
        );
        let g = p.layout(help, font(12.5, "regular"), theme.text_dim(), w);
        let gh = g.size().y;
        p.galley(pos2(x0, fr.bottom() + 10.0), g, theme.text_dim());

        // What to show: two columns of switches.
        let y = fr.bottom() + 10.0 + gh + 18.0;
        p.text(pos2(x0, y), Align2::LEFT_TOP, "What to show", font(13.0, "semibold"), theme.text_dim());
        let col_w = ((w - 20.0) / 2.0).min(340.0);
        let rows: [(&str, Option<&str>, &mut bool); 7] = [
            ("Album cover", Some("Off: always the Starlite icon"), &mut self.dprefs.show_cover),
            ("Song name", None, &mut self.dprefs.show_title),
            ("Artist", None, &mut self.dprefs.show_artist),
            ("Album name", Some("When hovering the picture"), &mut self.dprefs.show_album),
            ("Time bar", None, &mut self.dprefs.show_time),
            ("While paused", None, &mut self.dprefs.show_paused),
            ("Find covers online", Some("Local & Navidrome songs, via iTunes"), &mut self.dprefs.lookup_covers),
        ];
        let mut clicked = false;
        for (i, (label, sub, v)) in rows.into_iter().enumerate() {
            let (c, r) = (i % 2, i / 2);
            let rect = Rect::from_min_size(pos2(x0 + c as f32 * (col_w + 20.0), y + 24.0 + r as f32 * 44.0), vec2(col_w, 40.0));
            if toggle_row(ui, rect, Id::new(("dc_opt", i)), label, sub, v, theme) {
                clicked = true;
            }
        }
        if clicked || changed {
            if clicked || resp.lost_focus() || !resp.has_focus() {
                self.sound.click();
            }
            self.dprefs.save();
        }
    }

    /// Settings → YouTube: toggle, optional TV device-code sign-in, and audio cache.
    #[allow(clippy::too_many_arguments)]
    pub fn youtube_settings(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, x0: f32, y: f32, w: f32) -> f32 {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let mut on = self.yt.enabled();
        let mut g = crate::settings::Group::new(ui, els, theme, x0, y - 6.0, w, None);
        if crate::settings::switch_row(
            ui,
            theme,
            &mut g,
            Id::new("yt_on"),
            "YouTube Music",
            Some("Search, charts, radio and direct audio playback with EQ & effects"),
            &mut on,
        ) {
            self.sound.click();
            self.set_youtube(&ctx, on);
        }
        let mut y = g.end(els, ppp);
        if !on {
            return y;
        }

        // Optional YouTube Account (TV Device Flow — no API keys needed).
        let mut g = crate::settings::Group::new(ui, els, theme, x0, y, w, Some("YouTube Account (Optional)"));
        if let Some(name) = self.yt.account() {
            let r = g.row(ui, theme, crate::settings::row_h(true));
            let bw = crate::settings::button_w(ui, "Sign out", false).max(88.0);
            crate::settings::row_label(ui, theme, r, &format!("Signed in as {name}"), Some("Your YouTube playlists and Liked Music appear in Explore"), r.width() - bw - 16.0);
            let br = Rect::from_min_size(pos2(r.right() - bw, r.center().y - 15.0), vec2(bw, 30.0));
            if crate::settings::button(ui, icons, els, ppp, Id::new("yt_signout"), br, "Sign out", None, theme).clicked() {
                self.sound.click();
                self.yt.sign_out();
                self.yt_status = None;
                self.explore.account_playlists.clear();
            }
        } else if let Some(code) = self.yt_device_code.clone() {
            let r = g.row(ui, theme, 74.0);
            p.text(pos2(r.left(), r.top() + 20.0), Align2::LEFT_CENTER, "Enter this code at google.com/device:", font(13.0, "regular"), theme.text_dim());
            p.text(pos2(r.left(), r.top() + 48.0), Align2::LEFT_CENTER, &code.user_code, font(24.0, "bold"), theme.accent());
            let cw = crate::settings::button_w(ui, "Copy", true).max(80.0);
            let ow = crate::settings::button_w(ui, "Open", true).max(80.0);
            let cr = Rect::from_min_size(pos2(r.right() - cw - ow - 8.0, r.center().y - 15.0), vec2(cw, 30.0));
            if crate::settings::button(ui, icons, els, ppp, Id::new("yt_copy_code"), cr, "Copy", Some("copy"), theme).clicked() {
                self.sound.click();
                ctx.copy_text(code.user_code.clone());
                self.toast("Copied sign-in code");
            }
            let or = Rect::from_min_size(pos2(r.right() - ow, r.center().y - 15.0), vec2(ow, 30.0));
            if crate::settings::button(ui, icons, els, ppp, Id::new("yt_open_dev"), or, "Open", Some("external-link"), theme).clicked() {
                self.sound.click();
                ctx.open_url(egui::OpenUrl::new_tab(code.activation_url.clone()));
            }
            let r2 = g.row(ui, theme, 46.0);
            let bw = crate::settings::button_w(ui, "Cancel", false).max(80.0);
            crate::settings::row_label(ui, theme, r2, "Waiting for confirmation in your browser…", None, r2.width() - bw - 16.0);
            let br = Rect::from_min_size(pos2(r2.right() - bw, r2.center().y - 15.0), vec2(bw, 30.0));
            if crate::settings::button(ui, icons, els, ppp, Id::new("yt_cancel"), br, "Cancel", None, theme).clicked() {
                self.sound.click();
                self.yt.cancel_sign_in.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        } else {
            let r = g.row(ui, theme, crate::settings::row_h(true));
            let label = if self.yt_busy { "Connecting…" } else { "Sign in" };
            let bw = crate::settings::button_w(ui, label, true).max(96.0);
            crate::settings::row_label(ui, theme, r, "Connect your YouTube account", Some("Load your YouTube playlists and Liked Music"), r.width() - bw - 16.0);
            let br = Rect::from_min_size(pos2(r.right() - bw, r.center().y - 15.0), vec2(bw, 30.0));
            if crate::settings::button(ui, icons, els, ppp, Id::new("yt_signin"), br, label, Some("youtube"), theme).clicked() && !self.yt_busy {
                self.sound.click();
                self.sign_in_youtube(&ctx);
            }
        }
        y = g.end(els, ppp);
        if let Some((ok, msg)) = &self.yt_status {
            let c = if *ok { Color32::from_rgb(70, 190, 120) } else { Color32::from_rgb(235, 90, 100) };
            text_trunc(&p, pos2(x0 + 2.0, y - 14.0), Align2::LEFT_CENTER, msg, font(12.5, "semibold"), c, w);
            y += 16.0;
        }
        y = crate::settings::note(
            ui,
            theme,
            x0,
            y,
            w,
            "No API key or setup needed. Search, trending charts, radio and direct playback work automatically without signing in.",
        );

        // Downloads group: optional auto-conversion to MP3, FLAC, WAV, or any custom format.
        let mut dl = self.yt.download_prefs();
        let mut dl_changed = false;
        let mut g = crate::settings::Group::new(ui, els, theme, x0, y, w, Some("Downloads"));
        let conv_sub = if dl.auto_convert {
            format!("Downloaded songs are automatically saved as .{}", dl.target_ext())
        } else {
            "Off — saves original .m4a audio with full metadata & cover art".to_string()
        };
        if crate::settings::switch_row(
            ui,
            theme,
            &mut g,
            Id::new("yt_dl_convert"),
            "Auto-convert downloads",
            Some(&conv_sub),
            &mut dl.auto_convert,
        ) {
            self.sound.click();
            dl_changed = true;
        }
        if dl.auto_convert {
            use crate::convert::{DownloadFormat, DownloadPrefs, MP3_BITRATES};
            let picked = DownloadFormat::ALL.iter().position(|f| *f == dl.format).unwrap_or(0);
            let fmt_sub = match dl.format {
                DownloadFormat::Mp3 => "Built-in LAME MP3 encoder with full ID3 tags & cover art",
                DownloadFormat::Flac => "Built-in lossless FLAC encoder with tags & cover art",
                DownloadFormat::Wav => "Built-in uncompressed 16-bit PCM WAV with metadata",
                DownloadFormat::Custom => "Any extension — MP3/FLAC/WAV/M4A built-in, others use ffmpeg",
            };
            let labels = ["MP3", "FLAC", "WAV", "Custom"];
            if let Some(i) = self.choice_row(ui, els, ppp, &mut g, "yt_dl_fmt", "Format", Some(fmt_sub), &labels, picked, 66.0) {
                dl.format = DownloadFormat::ALL[i];
                dl_changed = true;
            }
            let target_ext = dl.target_ext();
            if target_ext == "mp3" {
                let bp = MP3_BITRATES.iter().position(|&b| b == dl.mp3_bitrate).unwrap_or(3);
                let blabels = ["128", "192", "256", "320"];
                if let Some(i) = self.choice_row(
                    ui,
                    els,
                    ppp,
                    &mut g,
                    "yt_dl_brate",
                    "MP3 bitrate",
                    Some("Higher bitrate keeps more audio detail (kbit/s)"),
                    &blabels,
                    bp,
                    58.0,
                ) {
                    dl.mp3_bitrate = MP3_BITRATES[i];
                    dl_changed = true;
                }
            }
            if dl.format == DownloadFormat::Custom {
                static HAS_FFMPEG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                let r = g.row(ui, theme, crate::settings::row_h(true).max(56.0));
                let fw = 148.0;
                let cleaned = DownloadPrefs::clean_ext(&dl.custom_ext);
                let ext_sub = if cleaned.is_empty() {
                    "Type an extension like ogg, opus, aiff, aac…".to_string()
                } else if DownloadPrefs::is_builtin_ext(&cleaned) {
                    format!(".{cleaned} — handled built-in (no ffmpeg needed)")
                } else if *HAS_FFMPEG.get_or_init(crate::convert::ffmpeg_available) {
                    format!(".{cleaned} — will convert using ffmpeg on PATH")
                } else {
                    format!(".{cleaned} — install ffmpeg on PATH to convert to this format")
                };
                crate::settings::row_label(ui, theme, r, "File extension", Some(&ext_sub), r.width() - fw - 16.0);
                let fr = Rect::from_min_size(pos2(r.right() - fw, r.center().y - 17.0), vec2(fw, 34.0));
                let before = dl.custom_ext.clone();
                crate::widgets::field(ui, els, ppp, fr, &mut dl.custom_ext, "ogg, opus, aiff…", false, true, theme);
                if dl.custom_ext != before {
                    dl_changed = true;
                }
            }
        }
        if dl_changed {
            self.yt.set_download_prefs(dl);
        }
        y = g.end(els, ppp);

        // Audio cache group.
        let (count, bytes) = self.yt.cache_stats();
        let mb = bytes as f64 / (1024.0 * 1024.0);
        let sub = if count == 0 {
            "Empty — played YouTube tracks are cached here for instant replay".to_string()
        } else {
            format!("{count} cached song{} · {mb:.1} MB (max 250 MB)", if count == 1 { "" } else { "s" })
        };
        let mut g = crate::settings::Group::new(ui, els, theme, x0, y, w, Some("Audio Cache"));
        let r = g.row(ui, theme, crate::settings::row_h(true));
        let bw = crate::settings::button_w(ui, "Clear cache", false).max(104.0);
        crate::settings::row_label(ui, theme, r, "Stream cache", Some(&sub), r.width() - bw - 16.0);
        let br = Rect::from_min_size(pos2(r.right() - bw, r.center().y - 15.0), vec2(bw, 30.0));
        if crate::settings::button(ui, icons, els, ppp, Id::new("yt_clear_cache"), br, "Clear cache", None, theme).clicked() {
            self.sound.click();
            self.yt.clear_cache();
            self.toast("Cleared YouTube audio cache");
        }
        g.end(els, ppp)
    }
}

/// Reusable YouTube track row for Search results and Artist Top Songs, matching
/// Starlite's playlist song row look & hover actions.
#[allow(clippy::too_many_arguments)]
fn draw_yt_track_row(
    ui: &mut Ui,
    icons: &mut Icons,
    row: Rect,
    t: &Track,
    i: usize,
    salt: &str,
    current: Option<&str>,
    liked_ids: &[String],
    blocked: bool,
    theme: Theme,
) -> Option<RowAct> {
    let resp = ui.interact(row, Id::new((salt, "row", i, &t.id)), Sense::click());
    let hovered = resp.contains_pointer() && !blocked;
    let rp = ui.painter();
    let ha = ui.ctx().animate_bool_with_time(Id::new((salt, "h", i, &t.id)), hovered, 0.12);
    if ha > 0.0 {
        let c = if theme.is_light() { Color32::from_black_alpha((10.0 * ha) as u8) } else { Color32::from_white_alpha((12.0 * ha) as u8) };
        rp.rect_filled(row, CornerRadius::same(10), c);
    }
    let is_cur = current == Some(t.id.as_str());
    let cy = row.center().y;
    let cov = 40.0;
    let art = Rect::from_center_size(pos2(row.left() + 10.0 + cov * 0.5, cy), Vec2::splat(cov));
    cover(ui, icons, art, t.artwork.as_deref(), 8.0, "disc-3", theme);
    let tx = art.right() + 14.0;
    let tw = (row.right() - 168.0 - tx).max(40.0);
    let rp = ui.painter();
    text_trunc(rp, pos2(tx, cy - 9.0), Align2::LEFT_CENTER, &t.title, font(14.0, "regular"), if is_cur { theme.accent() } else { theme.text() }, tw);
    let suffix = t.album.as_deref().filter(|a| !a.is_empty()).map(|a| format!(" · {a}")).unwrap_or_default();
    let (who, name_rects) = crate::widgets::artist_links(ui, Id::new((salt, "artist", i, &t.id)), pos2(tx, cy + 10.0), &t.artist, &suffix, font(12.5, "regular"), theme.text_dim(), theme.text(), tw);
    rp.text(pos2(row.right() - 14.0, cy), Align2::RIGHT_CENTER, fmt_duration(t.duration_ms), font(12.5, "regular"), theme.text_dim());

    let mut act = who.filter(|_| !blocked).map(RowAct::Artist);
    let liked = liked_ids.contains(&t.id);
    let mut over_action = name_rects.iter().any(|r| ui.rect_contains_pointer(r.expand2(vec2(1.0, 2.0))));
    let mut ax = row.right() - 68.0;
    if hovered || liked {
        let hc = pos2(ax, cy);
        let hr = ui.interact(Rect::from_center_size(hc, Vec2::splat(28.0)), Id::new((salt, "like", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        over_action |= hr.hovered();
        icons.paint(ui, if liked { "heart-fill" } else { "heart" }, hc, 15.5, if liked { theme.accent() } else { theme.text_dim() });
        if hr.on_hover_text(if liked { "Remove from Liked Music" } else { "Add to Liked Music" }).clicked() {
            act = Some(RowAct::Like(t.clone()));
        }
    }
    ax -= 30.0;
    if hovered {
        let dc = pos2(ax, cy);
        let dr = ui.interact(Rect::from_center_size(dc, Vec2::splat(28.0)), Id::new((salt, "dl", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        over_action |= dr.hovered();
        icons.paint(ui, "download", dc, 15.0, if dr.hovered() { theme.text() } else { theme.text_dim() });
        if dr.on_hover_text("Download to playlist or Navidrome").clicked() {
            act = Some(RowAct::Download(t.clone(), dc));
        }
        ax -= 30.0;
        let rc = pos2(ax, cy);
        let rr = ui.interact(Rect::from_center_size(rc, Vec2::splat(28.0)), Id::new((salt, "radio", i, &t.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        over_action |= rr.hovered();
        icons.paint(ui, "radio", rc, 15.0, if rr.hovered() { theme.text() } else { theme.text_dim() });
        if rr.on_hover_text("Start YouTube Music radio").clicked() {
            act = Some(RowAct::Radio(t.clone()));
        }
    }
    if resp.clicked() && !over_action && act.is_none() && !blocked {
        act = Some(RowAct::Play(i));
    }
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    act
}

/// Widescreen music-video / artwork preview stage for the Explore spotlight
/// and Search Top Result showcase. Hovering cycles through YouTube's storyboard
/// preview frames with a soft crossfade and reveals play (+ optional download)
/// controls. Returns `(stage_clicked, download_button_pos)`.
#[allow(clippy::too_many_arguments)]
fn paint_video_preview(
    ui: &mut Ui,
    icons: &mut Icons,
    rect: Rect,
    id: Id,
    video_id: Option<&str>,
    fallback_art: Option<&str>,
    badge: &str,
    blocked: bool,
    theme: Theme,
    animating: &mut bool,
) -> (bool, Option<egui::Pos2>) {
    let ctx = ui.ctx().clone();
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let hovered = !blocked && (resp.hovered() || ui.rect_contains_pointer(rect));
    let h = ctx.animate_bool_with_time(id.with("h"), hovered, 0.16);
    if h > 0.005 && h < 0.995 {
        *animating = true;
    }

    let radius = 16.0_f32;
    let mut drew_image = false;

    if let Some(vid) = video_id {
        let frames = [
            format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg"),
            format!("https://i.ytimg.com/vi/{vid}/hq1.jpg"),
            format!("https://i.ytimg.com/vi/{vid}/hq2.jpg"),
            format!("https://i.ytimg.com/vi/{vid}/hq3.jpg"),
        ];
        if hovered {
            let perf = crate::theme::perf_mode();
            if perf {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            } else {
                *animating = true;
            }
            // Warm all 4 storyboard frames so transitions are instant and flicker-free.
            let loaded: [Option<(egui::TextureId, Rect)>; 4] = [
                crate::widgets::cover_texture(&ctx, Some(&frames[0]), rect.size()),
                crate::widgets::cover_texture(&ctx, Some(&frames[1]), rect.size()),
                crate::widgets::cover_texture(&ctx, Some(&frames[2]), rect.size()),
                crate::widgets::cover_texture(&ctx, Some(&frames[3]), rect.size()),
            ];
            let t = ctx.input(|i| i.time) as f32;
            let phase = t / 1.15;
            let idx = (phase.floor() as usize) % 4;
            let next = (idx + 1) % 4;
            let blend = if perf { 0.0 } else { ((phase.fract() - 0.72) / 0.28).clamp(0.0, 1.0) };

            let primary = loaded[idx].or(loaded[0]);
            if let Some((tid, uv)) = primary {
                egui::Image::from_texture(egui::load::SizedTexture::new(tid, rect.size()))
                    .uv(uv)
                    .corner_radius(radius as u8)
                    .paint_at(ui, rect);
                drew_image = true;
                if blend > 0.01 {
                    if let Some((ntid, nuv)) = loaded[next] {
                        egui::Image::from_texture(egui::load::SizedTexture::new(ntid, rect.size()))
                            .uv(nuv)
                            .corner_radius(radius as u8)
                            .tint(Color32::from_white_alpha((255.0 * blend) as u8))
                            .paint_at(ui, rect);
                    }
                }
            }
        } else {
            // At rest: prefer crisp widescreen video thumbnail for video/spotlight cards,
            // or high-res album/playlist cover when that's the main subject.
            let prefer_thumb = matches!(badge, "SPOTLIGHT" | "MUSIC VIDEO" | "VIDEO PREVIEW");
            let rest_uri = if prefer_thumb { Some(frames[0].as_str()) } else { fallback_art.or(Some(frames[0].as_str())) };
            if let Some((tid, uv)) = crate::widgets::cover_texture(&ctx, rest_uri, rect.size()) {
                egui::Image::from_texture(egui::load::SizedTexture::new(tid, rect.size()))
                    .uv(uv)
                    .corner_radius(radius as u8)
                    .paint_at(ui, rect);
                drew_image = true;
            }
        }
    }

    if !drew_image {
        cover(ui, icons, rect, fallback_art, radius, "disc-3", theme);
    }

    let p = ui.painter();
    // Subtle dark vignette band along bottom edge for crisp icon/dot legibility.
    let scrim = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 44.0), rect.max);
    p.rect_filled(
        scrim,
        CornerRadius { nw: 0, ne: 0, sw: radius as u8, se: radius as u8 },
        Color32::from_black_alpha((88.0 + 48.0 * h) as u8),
    );
    // Subtle specular rim around the preview stage.
    p.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        egui::Stroke::new(1.0_f32, Color32::from_white_alpha((32.0 + 36.0 * h) as u8)),
        egui::StrokeKind::Inside,
    );

    // Top-left frosted glass pill badge.
    let live_preview = hovered && video_id.is_some();
    let label = if live_preview { "PREVIEW" } else { badge };
    if !label.is_empty() {
        let tw = p.layout_no_wrap(label.to_string(), font(10.0, "bold"), Color32::WHITE).size().x;
        let dot_w = if live_preview { 12.0 } else { 0.0 };
        let pill_r = Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 10.0), vec2(tw + 16.0 + dot_w, 22.0));
        p.rect_filled(pill_r, CornerRadius::same(11), Color32::from_black_alpha(145));
        p.rect_stroke(pill_r, CornerRadius::same(11), egui::Stroke::new(1.0_f32, Color32::from_white_alpha(38)), egui::StrokeKind::Inside);
        if live_preview {
            p.circle_filled(pos2(pill_r.left() + 11.0, pill_r.center().y), 3.5, theme.accent());
        }
        p.text(
            pos2(pill_r.left() + 8.0 + dot_w, pill_r.center().y),
            Align2::LEFT_CENTER,
            label,
            font(10.0, "bold"),
            Color32::WHITE,
        );
    }

    // Storyboard frame dots along bottom-center when hovering a video preview.
    if live_preview {
        let t = ctx.input(|i| i.time) as f32;
        let active = ((t / 1.15).floor() as usize) % 4;
        let cx = rect.center().x;
        let dy = rect.bottom() - 12.0;
        for k in 0..4 {
            let dx = cx + (k as f32 - 1.5) * 11.0;
            let on = k == active;
            p.circle_filled(
                pos2(dx, dy),
                if on { 3.2 } else { 2.2 },
                if on { Color32::WHITE } else { Color32::from_white_alpha(120) },
            );
        }
    }

    // Hover action buttons: bottom-right Play + top-right Download (for playable song stages).
    let mut dl_at: Option<egui::Pos2> = None;
    let mut over_dl = false;
    if h > 0.01 {
        let pc = rect.right_bottom() - vec2(24.0, 24.0);
        p.circle_filled(pc, 17.0 * (0.84 + 0.16 * h), theme.accent().gamma_multiply(0.95 * h));
        icons.paint(ui, "play", pc + vec2(1.0, 0.0), 15.0, Color32::WHITE.gamma_multiply(h));

        if matches!(badge, "SPOTLIGHT" | "MUSIC VIDEO") {
            let dc = rect.right_top() + vec2(-22.0, 22.0);
            let dr = ui
                .interact(Rect::from_center_size(dc, Vec2::splat(32.0)), id.with("dl"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Download to playlist or Navidrome");
            over_dl = dr.hovered();
            let dh = ctx.animate_bool_with_time(id.with("dlh"), dr.hovered(), 0.12);
            ui.painter().circle_filled(dc, 15.0 * (0.84 + 0.16 * h), Color32::from_black_alpha(((145.0 + 60.0 * dh) * h) as u8));
            icons.paint(ui, "download", dc, 13.5, Color32::WHITE.gamma_multiply(h));
            if dr.clicked() {
                dl_at = Some(dc);
            }
        }
    }

    let clicked = !blocked && resp.clicked() && !over_dl && dl_at.is_none();
    (clicked, dl_at)
}

/// Responsive glass card grid for Albums / Artists / Playlists search tabs.
#[allow(clippy::too_many_arguments)]
fn draw_card_grid(
    ui: &mut Ui,
    icons: &mut Icons,
    els: &mut Vec<El>,
    ppp: f32,
    x: f32,
    y: f32,
    w: f32,
    cards: &[Card],
    salt: &str,
    fallback: &'static str,
    theme: Theme,
) -> (f32, Option<usize>) {
    let pad = 22.0;
    let inner_w = (w - pad * 2.0).max(120.0);
    let gap = 18.0;
    let cols = ((inner_w + gap) / (164.0 + gap)).floor().max(1.0);
    let cw = (inner_w - gap * (cols - 1.0)) / cols;
    let ch = cw + 46.0;
    let rows = (cards.len() as f32 / cols).ceil().max(1.0);
    let panel_h = pad * 2.0 + rows * (ch + gap) - gap;
    let panel = Rect::from_min_size(pos2(x, y), vec2(w, panel_h));
    els.push(El::rect(panel, ppp, 26.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
    let mut clicked = None;
    let is_round = fallback == "mic-vocal";
    for (i, item) in cards.iter().enumerate() {
        let (c, r) = ((i as f32 % cols), (i as f32 / cols).floor());
        let card = Rect::from_min_size(pos2(x + pad + c * (cw + gap), y + pad + r * (ch + gap)), vec2(cw, ch));
        if !ui.is_rect_visible(card) {
            continue;
        }
        let id = Id::new((salt, i));
        let resp = ui.interact(card, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let h = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            let bg = if theme.is_light() { Color32::from_black_alpha((14.0 * h) as u8) } else { Color32::from_white_alpha((14.0 * h) as u8) };
            ui.painter().rect_filled(card.expand(6.0), CornerRadius::same(16), bg);
        }
        let art = Rect::from_min_size(card.min - vec2(0.0, 3.0 * h), Vec2::splat(cw));
        cover(ui, icons, art, item.art.as_deref(), if is_round { cw * 0.5 } else { 14.0 }, fallback, theme);
        text_trunc(ui.painter(), pos2(card.left() + 2.0, art.bottom() + 16.0), Align2::LEFT_CENTER, &item.title, font(14.0, "semibold"), theme.text(), cw - 4.0);
        text_trunc(ui.painter(), pos2(card.left() + 2.0, art.bottom() + 34.0), Align2::LEFT_CENTER, &item.sub, font(12.5, "regular"), theme.text_dim(), cw - 4.0);
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    (panel.bottom() + 20.0, clicked)
}

fn theme_bg(theme: Theme) -> Color32 {
    theme.background()
}

/// A glass bubble holding a horizontally scrolling row of cards.
#[allow(clippy::too_many_arguments)]
pub(crate) fn card_row(
    ui: &mut Ui,
    icons: &mut Icons,
    els: &mut Vec<El>,
    ppp: f32,
    dt: f32,
    bubble: Rect,
    title: &str,
    note: &str,
    items: &[Card],
    scroll: &mut f32,
    scroll_to: &mut f32,
    loading: bool,
    error: Option<&str>,
    theme: Theme,
    animating: &mut bool,
    key: &str,
    square_titles: bool,
    wheel_y: bool,
) -> Option<usize> {
    match card_row_ex(ui, icons, els, ppp, dt, bubble, title, note, items, scroll, scroll_to, loading, error, theme, animating, key, square_titles, wheel_y, false) {
        Some(CardAct::Play(i)) => Some(i),
        _ => None,
    }
}

/// Like `card_row`, and when `downloadable` is true, hovering a song card reveals
/// a circular download button in its top-right corner.
#[allow(clippy::too_many_arguments)]
pub(crate) fn card_row_ex(
    ui: &mut Ui,
    icons: &mut Icons,
    els: &mut Vec<El>,
    ppp: f32,
    dt: f32,
    bubble: Rect,
    title: &str,
    note: &str,
    items: &[Card],
    scroll: &mut f32,
    scroll_to: &mut f32,
    loading: bool,
    error: Option<&str>,
    theme: Theme,
    animating: &mut bool,
    key: &str,
    square_titles: bool,
    // The mouse wheel scrolls the row (off inside a page that scrolls itself:
    // then only sideways scrolling moves the row).
    wheel_y: bool,
    downloadable: bool,
) -> Option<CardAct> {
    let ctx = ui.ctx().clone();
    els.push(El::rect(bubble, ppp, 26.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0));
    let p = ui.painter().clone();
    let tr = text_trunc(&p, pos2(bubble.left() + 22.0, bubble.top() + 28.0), Align2::LEFT_CENTER, title, font(18.0, "bold"), theme.text(), 300.0);
    if !note.is_empty() {
        p.text(pos2(tr.right() + 10.0, bubble.top() + 29.0), Align2::LEFT_CENTER, note, font(12.0, "regular"), theme.text_dim());
    }

    let inner = Rect::from_min_max(pos2(bubble.left() + 18.0, bubble.top() + 52.0), pos2(bubble.right() - 18.0, bubble.bottom() - 12.0));
    let cw = (inner.height() - 44.0).max(60.0);
    let gap = 16.0;
    let n = items.len();
    let total = n as f32 * (cw + gap) - gap;
    let max = (total - inner.width()).max(0.0);

    if ui.rect_contains_pointer(bubble) {
        let d = ctx.input(|i| i.smooth_scroll_delta);
        let delta = if d.x.abs() > d.y.abs() { d.x } else if wheel_y { d.y } else { 0.0 };
        if delta != 0.0 {
            *scroll_to = (*scroll_to - delta).clamp(0.0, max);
        }
    }
    // Arrows (top right) page through a row that doesn't fit.
    if max > 0.5 {
        let step = (inner.width() - cw).max(cw + gap);
        for (k, (dir, angle)) in [(-1.0_f32, 0.0_f32), (1.0, std::f32::consts::PI)].into_iter().enumerate() {
            let c = pos2(bubble.right() - 62.0 + k as f32 * 40.0, bubble.top() + 28.0);
            let can = if dir < 0.0 { *scroll_to > 0.5 } else { *scroll_to < max - 0.5 };
            let id = Id::new((key, "arrow", k));
            let resp = ui.interact(Rect::from_center_size(c, Vec2::splat(32.0)), id, if can { Sense::click() } else { Sense::hover() });
            let resp = if can { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
            let h = ctx.animate_bool_with_time(id.with("h"), resp.hovered() && can, 0.16);
            let pr = ctx.animate_bool_with_time(id.with("p"), resp.is_pointer_button_down_on() && can, 0.09);
            let size = 32.0 * (0.84 + 0.16 * h) + 4.0 * pr;
            els.push(El::rect(Rect::from_center_size(c, Vec2::splat(size)), ppp, size * 0.5, 0.6 + 0.4 * h, 3.0, Kind::Layered, 0.45 * h, pr));
            let tint = if can { theme.text() } else { theme.text_dim().gamma_multiply(0.45) };
            icons.paint_rotated(ui, "chevron-left", c, 16.0, tint, angle);
            if resp.clicked() && can {
                *scroll_to = (*scroll_to + dir * step).clamp(0.0, max);
            }
        }
    }
    *scroll_to = scroll_to.clamp(0.0, max);
    *scroll += (*scroll_to - *scroll) * (dt * 14.0).min(1.0);
    if (*scroll - *scroll_to).abs() < 0.3 {
        *scroll = *scroll_to;
    } else {
        *animating = true;
    }

    let mut cu = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    cu.set_clip_rect(inner.intersect(ui.clip_rect()));

    if n == 0 {
        if loading {
            // Skeleton cards while the mix loads.
            let pulse = 0.5 + 0.5 * (ctx.input(|i| i.time) as f32 * 3.0).sin();
            *animating = true;
            let c = if theme.is_light() { Color32::from_black_alpha((10.0 + 8.0 * pulse) as u8) } else { Color32::from_white_alpha((10.0 + 8.0 * pulse) as u8) };
            let mut x = inner.left();
            while x < inner.right() {
                cu.painter().rect_filled(Rect::from_min_size(pos2(x, inner.top()), Vec2::splat(cw)), CornerRadius::same(14), c);
                cu.painter().rect_filled(Rect::from_min_size(pos2(x, inner.top() + cw + 10.0), vec2(cw * 0.7, 10.0)), CornerRadius::same(5), c);
                x += cw + gap;
            }
        } else if let Some(e) = error {
            text_trunc(cu.painter(), inner.center(), Align2::CENTER_CENTER, e, font(13.5, "semibold"), theme.text_dim(), inner.width() - 20.0);
        } else {
            cu.painter().text(inner.center(), Align2::CENTER_CENTER, "Nothing here right now. Try refreshing.", font(13.5, "semibold"), theme.text_dim());
        }
        return None;
    }

    let mut action: Option<CardAct> = None;
    for (i, item) in items.iter().enumerate() {
        let x = inner.left() + i as f32 * (cw + gap) - *scroll;
        if x > inner.right() || x + cw < inner.left() {
            continue;
        }
        let card = Rect::from_min_size(pos2(x, inner.top()), vec2(cw, cw + 44.0));
        let id = Id::new((key, i));
        let resp = cu.interact(card, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let card_hovered = resp.hovered() || cu.rect_contains_pointer(card);
        let h = ctx.animate_bool_with_time(id.with("h"), card_hovered, 0.16);
        let art = Rect::from_min_size(pos2(x, inner.top() + 3.0 - 3.0 * h), Vec2::splat(cw));
        cover(&cu, icons, art, item.art.as_deref(), 14.0, "disc-3", theme);
        let mut over_dl = false;
        if h > 0.01 {
            // Bottom-right play badge.
            let c = art.right_bottom() - vec2(24.0, 24.0);
            cu.painter().circle_filled(c, 16.0 * (0.8 + 0.2 * h), Color32::from_black_alpha((150.0 * h) as u8));
            let _ = square_titles;
            icons.paint(&cu, "play", c + vec2(1.0, 0.0), 14.0, Color32::WHITE.gamma_multiply(h));
            // Top-right download button on song cards.
            if downloadable {
                let dc = art.right_top() + vec2(-22.0, 22.0);
                let dr = cu.interact(Rect::from_center_size(dc, Vec2::splat(32.0)), id.with("dl"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Download to playlist or Navidrome");
                over_dl = dr.hovered();
                let dh = ctx.animate_bool_with_time(id.with("dlh"), dr.hovered(), 0.12);
                cu.painter().circle_filled(dc, 15.0 * (0.82 + 0.18 * h), Color32::from_black_alpha(((145.0 + 55.0 * dh) * h) as u8));
                icons.paint(&cu, "download", dc, 13.5, Color32::WHITE.gamma_multiply(h));
                if dr.clicked() {
                    action = Some(CardAct::Download(i, dc));
                }
            }
        }
        let cp = cu.painter();
        text_trunc(cp, pos2(x + 2.0, art.bottom() + 14.0), Align2::LEFT_CENTER, &item.title, font(13.5, "semibold"), theme.text(), cw - 4.0);
        text_trunc(cp, pos2(x + 2.0, art.bottom() + 32.0), Align2::LEFT_CENTER, &item.sub, font(12.0, "regular"), theme.text_dim(), cw - 4.0);
        if resp.clicked() && !over_dl && action.is_none() {
            action = Some(CardAct::Play(i));
        }
    }
    action
}

/// A settings row: label (+ optional line under it) and an animated switch
/// on the right. The whole row toggles. Returns true when it was flipped.
#[allow(clippy::too_many_arguments)]
pub fn toggle_row(ui: &mut Ui, r: Rect, id: Id, label: &str, sub: Option<&str>, on: &mut bool, theme: Theme) -> bool {
    let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let ctx = ui.ctx().clone();
    let h = ctx.animate_bool_with_time(id.with("h"), resp.hovered(), 0.14);
    let p = ui.painter();
    if h > 0.0 {
        let c = if theme.is_light() { Color32::from_black_alpha((9.0 * h) as u8) } else { Color32::from_white_alpha((10.0 * h) as u8) };
        p.rect_filled(r.expand2(vec2(8.0, 2.0)), CornerRadius::same(12), c);
    }
    let tw = r.width() - 70.0;
    match sub {
        Some(s) => {
            text_trunc(p, pos2(r.left(), r.center().y - 9.0), Align2::LEFT_CENTER, label, font(14.0, "semibold"), theme.text(), tw);
            text_trunc(p, pos2(r.left(), r.center().y + 10.0), Align2::LEFT_CENTER, s, font(12.0, "regular"), theme.text_dim(), tw);
        }
        None => {
            text_trunc(p, pos2(r.left(), r.center().y), Align2::LEFT_CENTER, label, font(14.0, "semibold"), theme.text(), tw);
        }
    }
    let flipped = resp.clicked();
    if flipped {
        *on = !*on;
    }
    switch(ui, id, pos2(r.right() - 22.0, r.center().y), *on, theme);
    flipped
}

/// An on / off switch centred on `c` (the accent when on).
pub fn switch(ui: &Ui, id: Id, c: egui::Pos2, on: bool, theme: Theme) {
    let p = ui.painter();
    let t = ui.ctx().animate_bool_with_time(id.with("t"), on, 0.16);
    let track = Rect::from_center_size(c, vec2(40.0, 24.0));
    let off_c = if theme.is_light() { Color32::from_black_alpha(34) } else { Color32::from_white_alpha(30) };
    let on_c = theme.accent();
    p.rect_filled(track, CornerRadius::same(12), lerp_color(off_c, on_c, t));
    // The knob stays easy to see on a very light accent.
    let light_accent = on_c.r() as u32 + on_c.g() as u32 + on_c.b() as u32 > 600;
    let knob_c = if t > 0.5 && light_accent { Color32::from_rgb(28, 28, 32) } else { Color32::WHITE };
    let kc = pos2(track.left() + 12.0 + 16.0 * t, track.center().y);
    p.circle_filled(kc + vec2(0.0, 1.0), 10.0, Color32::from_black_alpha(36));
    p.circle_filled(kc, 9.5, knob_c);
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}
