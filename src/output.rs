//! Where the sound goes: the output picked in the player bar's dropup or in
//! Settings → Playback (output.json), or the system's default. Your own
//! files and server songs switch over while they play; YouTube songs play in
//! YouTube's player (a web view), which always uses the system's default.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use egui::{pos2, vec2, Align2, CursorIcon, Id, Pos2, Rect, Sense, Stroke, Ui};
use serde::{Deserialize, Serialize};

use crate::app::{smooth, Starlite};
use crate::glass::{El, Kind};
use crate::icons::Icons;
use crate::widgets::{font, text_trunc};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct OutputPrefs {
    /// The output's name; None: the system's default.
    pub device: Option<String>,
}

impl OutputPrefs {
    fn file() -> std::path::PathBuf {
        crate::library::data_dir().join("output.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let f = Self::file();
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(f, s);
        }
    }
}

/// The output picked (None: the system's default), for the other sounds
/// (clicks, shelf previews) that open their own output.
static PICKED: Mutex<Option<Option<String>>> = Mutex::new(None);

pub fn picked() -> Option<String> {
    PICKED.lock().unwrap().get_or_insert_with(|| OutputPrefs::load().device).clone()
}

/// Opens the picked output (or the system's default, also when it's gone).
pub fn open_stream() -> Result<(rodio::OutputStream, rodio::OutputStreamHandle), String> {
    if let Some(s) = picked().as_deref().and_then(crate::audio::find_device).and_then(|d| rodio::OutputStream::try_from_device(&d).ok()) {
        return Ok(s);
    }
    rodio::OutputStream::try_default().map_err(|e| e.to_string())
}

/// The outputs there are, looked up in the background (asking the system
/// takes a moment) and again every few seconds while they're on screen.
#[derive(Default)]
pub struct Outputs {
    found: Arc<Mutex<(Vec<String>, Option<String>)>>,
    busy: Arc<AtomicBool>,
    at: f64,
}

impl Outputs {
    /// (the outputs, the system's default one)
    pub fn get(&mut self, now: f64, ctx: &egui::Context) -> (Vec<String>, Option<String>) {
        if (self.at == 0.0 || now - self.at > 3.0) && !self.busy.swap(true, Ordering::SeqCst) {
            self.at = now;
            let (found, busy, ctx) = (self.found.clone(), self.busy.clone(), ctx.clone());
            std::thread::spawn(move || {
                let list = crate::audio::output_devices();
                let def = crate::audio::default_device();
                *found.lock().unwrap() = (list, def);
                busy.store(false, Ordering::SeqCst);
                ctx.request_repaint();
            });
        }
        self.found.lock().unwrap().clone()
    }
}

/// The dropup above the player bar.
pub struct OutPop {
    pub anchor: Pos2,
    pub open_t: f32,
}

/// The rows: the system's default, then each output (None: the default).
fn choices(list: &[String]) -> Vec<Option<String>> {
    std::iter::once(None).chain(list.iter().cloned().map(Some)).collect()
}

impl Starlite {
    /// Plays through this output from now on (and remembers it).
    pub fn set_output(&mut self, device: Option<String>) {
        if self.out_prefs.device == device {
            return;
        }
        self.out_prefs.device = device.clone();
        self.out_prefs.save();
        *PICKED.lock().unwrap() = Some(device.clone());
        self.audio.set_device(device);
        // The clicks too (shelf previews follow on their next song).
        self.sound.reopen();
    }

    /// The dropup: the outputs, the one in use ticked. Picking one closes it.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_output_popover(&mut self, ui: &mut Ui, icons: &mut Icons, ppp: f32, dt: f32, full: Rect, time: f32, nav_w: f32, animating: &mut bool) {
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let (list, def) = self.outputs.get(self.time, &ctx);
        let Some(pop) = self.out_pop.as_mut() else { return };
        pop.open_t = (pop.open_t + dt * 8.0).min(1.0);
        if pop.open_t < 1.0 {
            *animating = true;
        }
        let ot = smooth(pop.open_t);
        let back = ui.interact(full, ui.id().with("out_back"), Sense::click());

        let rows = choices(&list);
        let row_h = 40.0;
        let w = 320.0;
        let h = (14.0 + 30.0 + rows.len() as f32 * row_h + 10.0).min(full.height() - 140.0);
        let max_x = self.card.map(|c| c.left() - w - 10.0).unwrap_or(full.right() - w - 10.0).max(nav_w + 10.0);
        let panel = Rect::from_min_size(pos2((pop.anchor.x - w * 0.5).clamp(nav_w + 10.0, max_x), pop.anchor.y - 30.0 - h + 10.0 * (1.0 - ot)), vec2(w, h));
        let mut els = vec![El::rect(panel, ppp, 20.0, 1.0, 10.0, Kind::Glass, 0.0, 0.0)];
        let slot = ui.painter().add(egui::Shape::Noop);
        let p = ui.painter().clone();
        let (fg, dim) = (theme.text().gamma_multiply(ot), theme.text_dim().gamma_multiply(ot));

        p.text(pos2(panel.left() + 22.0, panel.top() + 24.0), Align2::LEFT_CENTER, "Output", font(13.5, "semibold"), fg);
        let mut picked: Option<Option<String>> = None;
        let mut y = panel.top() + 44.0;
        for (i, choice) in rows.iter().enumerate() {
            if y + row_h > panel.bottom() - 6.0 {
                break;
            }
            let r = Rect::from_min_size(pos2(panel.left() + 10.0, y), vec2(w - 20.0, row_h - 4.0));
            let id = Id::new(("out_row", i));
            let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let hv = ctx.animate_bool_with_time(id.with("h"), resp.hovered(), 0.14);
            *animating |= hv > 0.0 && hv < 1.0;
            if hv > 0.001 {
                els.push(El::rect(r, ppp, 12.0, hv, 2.0, Kind::Layered, 0.3, 0.0));
            }
            let on = self.out_prefs.device.as_deref() == choice.as_deref();
            let (name, sub) = match choice {
                None => ("System default".to_string(), def.clone()),
                Some(n) => (n.clone(), None),
            };
            let tw = w - 20.0 - 52.0;
            match sub {
                Some(s) => {
                    text_trunc(&p, pos2(r.left() + 12.0, r.center().y - 8.0), Align2::LEFT_CENTER, &name, font(13.5, if on { "semibold" } else { "regular" }), fg, tw);
                    text_trunc(&p, pos2(r.left() + 12.0, r.center().y + 9.0), Align2::LEFT_CENTER, &s, font(11.5, "regular"), dim, tw);
                }
                None => {
                    text_trunc(&p, pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, &name, font(13.5, if on { "semibold" } else { "regular" }), fg, tw);
                }
            }
            let ct = ctx.animate_bool_with_time(id.with("on"), on, 0.16);
            if ct > 0.01 {
                icons.paint(ui, "check", pos2(r.right() - 18.0, r.center().y), 16.0, theme.accent().gamma_multiply(ot * ct));
            }
            if i == 0 && rows.len() > 1 {
                p.line_segment([pos2(panel.left() + 22.0, y + row_h - 2.0), pos2(panel.right() - 22.0, y + row_h - 2.0)], Stroke::new(1.0_f32, dim.gamma_multiply(0.3)));
            }
            if resp.clicked() {
                picked = Some(choice.clone());
            }
            y += row_h;
        }

        let mut frame = self.base_frame(full, ppp, time, nav_w);
        frame.overlay = true;
        self.set_frame(ui, slot, full, frame, &els);

        if let Some(d) = picked {
            self.sound.click();
            self.set_output(d);
            self.out_pop = None;
            return;
        }
        let inside = back.interact_pointer_pos().is_some_and(|q| panel.contains(q));
        if (back.clicked() && !inside) || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.out_pop = None;
        }
    }

    /// Settings → Playback → Output: the same choices as rows, the one in
    /// use ticked. Returns where the next thing goes.
    #[allow(clippy::too_many_arguments)]
    pub fn output_settings(&mut self, ui: &mut Ui, icons: &mut Icons, els: &mut Vec<El>, ppp: f32, x: f32, y: f32, w: f32) -> f32 {
        use crate::settings::{note, row_h, row_hover, row_label, Group, PAD};
        let theme = self.theme;
        let ctx = ui.ctx().clone();
        let (list, def) = self.outputs.get(self.time, &ctx);
        let mut g = Group::new(ui, els, theme, x, y, w, Some("Output"));
        let mut picked: Option<Option<String>> = None;
        for (i, choice) in choices(&list).iter().enumerate() {
            let sub = if choice.is_none() { def.as_deref() } else { None };
            let r = g.row(ui, theme, row_h(sub.is_some()));
            let id = Id::new(("out_set", i));
            let resp = ui.interact(r.expand2(vec2(PAD - 6.0, 0.0)), id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            row_hover(ui, theme, r, ctx.animate_bool_with_time(id.with("h"), resp.hovered(), 0.12));
            row_label(ui, theme, r, choice.as_deref().unwrap_or("System default"), sub, r.width() - 40.0);
            let on = self.out_prefs.device.as_deref() == choice.as_deref();
            let ct = ctx.animate_bool_with_time(id.with("on"), on, 0.16);
            if ct > 0.01 {
                icons.paint(ui, "check", pos2(r.right() - 10.0, r.center().y), 16.0, theme.accent().gamma_multiply(ct));
            }
            if resp.clicked() {
                picked = Some(choice.clone());
            }
        }
        let y = g.end(els, ppp);
        if let Some(d) = picked {
            self.sound.click();
            self.set_output(d);
        }
        note(ui, theme, x, y, w, "Your own files and server songs move over while they play. YouTube songs always play through the system's default output.")
    }
}
