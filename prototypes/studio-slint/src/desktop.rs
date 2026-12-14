// Windows System Media Transport Controls; all state stays on Studio's UI thread.
use super::{State, Studio};
use crate::media::Entry;
use crate::session::{PlaybackCommand, PlaybackPhase};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::ComponentHandle;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) struct Desktop {
    controls: MediaControls,
    events: mpsc::Receiver<MediaControlEvent>,
    track: Option<Entry>,
    last: Option<(bool, u64)>,
    updated: Instant,
}
impl Desktop {
    pub(super) fn new(ui: &Studio) -> Option<Self> {
        let handle = ui.window().window_handle();
        let RawWindowHandle::Win32(hwnd) = handle.window_handle().ok()?.as_raw() else {
            return None;
        };
        let mut controls = MediaControls::new(PlatformConfig {
            dbus_name: "sondle",
            display_name: "Sondle",
            hwnd: Some(hwnd.hwnd.get() as *mut std::ffi::c_void),
        })
        .ok()?;
        let (tx, events) = mpsc::sync_channel(32);
        controls
            .attach(move |event| {
                let _ = tx.try_send(event);
            })
            .ok()?;
        Some(Self {
            controls,
            events,
            track: None,
            last: None,
            updated: Instant::now(),
        })
    }
    pub(super) fn poll(&mut self, ui: &Studio, s: &mut State) {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            changed = true;
            match event {
                MediaControlEvent::Play => {
                    if let Some(p) = &s.playback {
                        p.command(PlaybackCommand::Resume);
                    } else {
                        s.start();
                    }
                }
                MediaControlEvent::Pause | MediaControlEvent::Stop => {
                    s.command(PlaybackCommand::Pause)
                }
                MediaControlEvent::Toggle => s.toggle_play(),
                MediaControlEvent::Next => s.command(PlaybackCommand::Next),
                MediaControlEvent::Previous => s.command(PlaybackCommand::Previous),
                MediaControlEvent::SetPosition(position) => {
                    s.seek_to(position.0.as_millis().min(u64::MAX as u128) as u64)
                }
                _ => {}
            }
        }
        if changed {
            s.render(ui);
        }
        let entry = s.list.current.as_ref().map(|i| &i.entry);
        let new_track = self.track.as_ref() != entry;
        if new_track {
            if let Some(item) = &s.list.current {
                let album = s
                    .known
                    .iter()
                    .find(|r| r.item.entry == item.entry)
                    .map(|r| r.album.as_str());
                let _ = self.controls.set_metadata(MediaMetadata {
                    title: Some(&item.title),
                    artist: Some(&item.subtitle),
                    album,
                    duration: s.duration().map(Duration::from_millis),
                    ..Default::default()
                });
            }
            self.track = entry.cloned();
        }
        let playing = s.playback.is_some()
            && !matches!(
                s.snapshot.as_ref().map(|x| &x.phase),
                Some(PlaybackPhase::Paused | PlaybackPhase::Finished | PlaybackPhase::Failed(_))
            );
        let position = s.position_ms() / 1000;
        if new_track
            || self.last.map(|(p, _)| p) != Some(playing)
            || (self.updated.elapsed() >= Duration::from_secs(1)
                && self.last != Some((playing, position)))
        {
            let progress = Some(MediaPosition(Duration::from_millis(s.position_ms())));
            let status = if self.track.is_none() {
                MediaPlayback::Stopped
            } else if playing {
                MediaPlayback::Playing { progress }
            } else {
                MediaPlayback::Paused { progress }
            };
            let _ = self.controls.set_playback(status);
            self.last = Some((playing, position));
            self.updated = Instant::now();
        }
    }
}
