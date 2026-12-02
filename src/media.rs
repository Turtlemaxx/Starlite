//! The keyboard's media keys (play / pause, next, previous) and the
//! system's media controls: Windows' media overlay (SMTC) and, on Linux,
//! MPRIS. Starlite tells the system what's playing; the system hands back
//! the keys, even while another app is in front.

use std::sync::mpsc::{channel, Receiver};

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};

use crate::library::Track;

/// A media key (or the system's own buttons).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Toggle,
    Play,
    Pause,
    Next,
    Prev,
}

pub struct Media {
    controls: Option<MediaControls>,
    rx: Receiver<Key>,
    /// What the system was last told (song, playing / paused / stopped).
    shown: Option<(String, u8)>,
}

impl Media {
    pub fn new(hwnd: Option<isize>, ctx: egui::Context) -> Media {
        let (tx, rx) = channel();
        let controls = (|| {
            #[cfg(windows)]
            let hwnd = Some(hwnd? as *mut std::ffi::c_void);
            #[cfg(not(windows))]
            let hwnd = {
                let _ = hwnd;
                None
            };
            let mut c = MediaControls::new(PlatformConfig { display_name: "Starlite", dbus_name: "starlite", hwnd }).ok()?;
            c.attach(move |e| {
                let k = match e {
                    MediaControlEvent::Toggle => Key::Toggle,
                    MediaControlEvent::Play => Key::Play,
                    MediaControlEvent::Pause | MediaControlEvent::Stop => Key::Pause,
                    MediaControlEvent::Next => Key::Next,
                    MediaControlEvent::Previous => Key::Prev,
                    _ => return,
                };
                let _ = tx.send(k);
                ctx.request_repaint();
            })
            .ok()?;
            Some(c)
        })();
        Media { controls, rx, shown: None }
    }

    /// The keys pressed since last time.
    pub fn keys(&self) -> Vec<Key> {
        self.rx.try_iter().collect()
    }

    /// Tells the system what's playing (only when it changed).
    pub fn show(&mut self, track: Option<&Track>, playing: Option<bool>) {
        let Some(c) = self.controls.as_mut() else { return };
        let state = match playing {
            Some(true) => 2,
            Some(false) => 1,
            None => 0,
        };
        let now = (track.map(|t| t.id.clone()).unwrap_or_default(), state);
        if self.shown.as_ref() == Some(&now) {
            return;
        }
        let song_changed = self.shown.as_ref().map(|s| &s.0) != Some(&now.0);
        self.shown = Some(now);
        if song_changed {
            if let Some(t) = track {
                // A cover the system can load by itself: a file, or YouTube's picture.
                let cover = t.artwork.as_deref().and_then(|a| {
                    if a.starts_with("https://i.ytimg.com/") {
                        Some(a.to_string())
                    } else if std::path::Path::new(a).is_file() {
                        Some(format!("file://{a}"))
                    } else {
                        None
                    }
                });
                let duration = (t.duration_ms > 0).then(|| std::time::Duration::from_millis(t.duration_ms));
                let _ = c.set_metadata(MediaMetadata { title: Some(&t.title), artist: Some(&t.artist), album: t.album.as_deref(), cover_url: cover.as_deref(), duration });
            }
        }
        let _ = c.set_playback(match state {
            2 => MediaPlayback::Playing { progress: None },
            1 => MediaPlayback::Paused { progress: None },
            _ => MediaPlayback::Stopped,
        });
    }
}
