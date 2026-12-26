//! Системные медиа-кнопки и MPRIS (Linux / D-Bus) через `souvlaki`.
//!
//! Инициализация намеренно не паникует: если D-Bus недоступен, менеджер
//! пишет предупреждение и плеер продолжает работать без медиа-кнопок.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

use crate::models::Track;

const DBUS_NAME: &str = "mellow";
const DISPLAY_NAME: &str = "Mellow";
const SEEK_STEP_SECS: f32 = 5.0;
const PROGRESS_UPDATE_INTERVAL: Duration = Duration::from_secs(1);

/// Команды, которые системные медиа-кнопки шлют в основной поток.
#[derive(Clone, Debug, PartialEq)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    /// Абсолютная перемотка в секундах.
    SeekTo(f32),
    /// Относительная перемотка в секундах (может быть отрицательной).
    SeekBy(f32),
}

/// Состояние воспроизведения для MPRIS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Paused,
    Playing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MetadataKey {
    title: Option<String>,
    artist: Option<String>,
    duration: Option<Duration>,
    cover_url: Option<String>,
}

pub struct MediaControlsManager {
    controls: Option<MediaControls>,
    enabled: bool,
    command_tx: Sender<MediaCommand>,
    command_rx: Receiver<MediaCommand>,
    last_metadata: Option<MetadataKey>,
    last_playback_status: Option<PlaybackState>,
    last_progress_at: Option<Instant>,
    force_position_update: bool,
}

impl MediaControlsManager {
    pub fn new() -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        Self {
            controls: None,
            enabled: false,
            command_tx,
            command_rx,
            last_metadata: None,
            last_playback_status: None,
            last_progress_at: None,
            force_position_update: false,
        }
    }

    /// Включены ли медиа-кнопки в настройках (даже если D-Bus не поднялся).
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Реальный MPRIS-сервис активен (D-Bus подключён).
    pub fn is_active(&self) -> bool {
        self.controls.is_some()
    }

    /// Включает/выключает MPRIS и поднимает/отпускает D-Bus-сервис.
    pub fn sync_enabled(&mut self, enabled: bool, ctx: &eframe::egui::Context) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.last_metadata = None;
        self.last_playback_status = None;
        self.last_progress_at = None;
        self.force_position_update = false;

        if enabled {
            self.start(ctx.clone());
        } else if let Some(mut controls) = self.controls.take() {
            if let Err(err) = controls.detach() {
                warn(format!("не удалось отключить MPRIS: {err}"));
            }
        }
    }

    fn start(&mut self, ctx: eframe::egui::Context) {
        let config = PlatformConfig {
            dbus_name: DBUS_NAME,
            display_name: DISPLAY_NAME,
            hwnd: None,
        };
        let mut controls = match MediaControls::new(config) {
            Ok(controls) => controls,
            Err(err) => {
                warn(format!("не удалось создать MPRIS-контролы: {err}"));
                return;
            }
        };
        let command_tx = self.command_tx.clone();
        if let Err(err) = controls.attach(move |event| {
            if let Some(command) = map_control_event(event) {
                let _ = command_tx.send(command);
                ctx.request_repaint();
            }
        }) {
            warn(format!(
                "MPRIS/D-Bus недоступен, медиа-кнопки отключены: {err}"
            ));
            return;
        }
        self.controls = Some(controls);
    }

    /// Забирает очередную команду от системных медиа-кнопок.
    pub fn try_recv_command(&mut self) -> Option<MediaCommand> {
        self.command_rx.try_recv().ok()
    }

    /// Обновляет метаданные MPRIS только при их изменении.
    pub fn set_metadata(
        &mut self,
        title: Option<&str>,
        artist: Option<&str>,
        duration: Option<Duration>,
        cover_path: Option<&Path>,
    ) {
        if self.controls.is_none() {
            return;
        }
        let cover_url = cover_path.and_then(local_cover_url);
        let key = MetadataKey {
            title: title.map(str::to_owned),
            artist: artist.map(str::to_owned),
            duration,
            cover_url: cover_url.clone(),
        };
        if self.last_metadata.as_ref() == Some(&key) {
            return;
        }

        let metadata = MediaMetadata {
            title,
            album: None,
            artist,
            cover_url: cover_url.as_deref(),
            duration,
        };
        let result = self.controls.as_mut().map(|controls| controls.set_metadata(metadata));
        match result {
            Some(Ok(())) => self.last_metadata = Some(key),
            Some(Err(err)) => {
                warn(format!("не удалось обновить метаданные MPRIS: {err}"));
                self.controls = None;
            }
            None => {}
        }
    }

    /// Обновляет статус и позицию. Статус отправляется сразу при изменении,
    /// позиция — раз в секунду во время воспроизведения или по запросу
    /// (перемотка/смена трека), но не на каждом кадре UI.
    pub fn set_playback(&mut self, state: PlaybackState, position_secs: f32) {
        if self.controls.is_none() {
            return;
        }
        let position_secs = if position_secs.is_finite() {
            position_secs.max(0.0)
        } else {
            0.0
        };
        let now = Instant::now();
        if !playback_update_due(
            state,
            self.last_playback_status,
            self.last_progress_at,
            self.force_position_update,
            now,
            PROGRESS_UPDATE_INTERVAL,
        ) {
            return;
        }

        let progress = Some(MediaPosition(
            Duration::try_from_secs_f32(position_secs).unwrap_or(Duration::ZERO),
        ));
        let playback = match state {
            PlaybackState::Stopped => MediaPlayback::Stopped,
            PlaybackState::Paused => MediaPlayback::Paused { progress },
            PlaybackState::Playing => MediaPlayback::Playing { progress },
        };
        let result = self
            .controls
            .as_mut()
            .map(|controls| controls.set_playback(playback));
        match result {
            Some(Ok(())) => {
                self.last_playback_status = Some(state);
                self.last_progress_at = Some(now);
                self.force_position_update = false;
            }
            Some(Err(err)) => {
                warn(format!("не удалось обновить статус MPRIS: {err}"));
                self.controls = None;
            }
            None => {}
        }
    }

    /// Просит отправить позицию внеочередно (после перемотки/смены трека).
    pub fn request_position_refresh(&mut self) {
        self.force_position_update = true;
    }
}

impl Default for MediaControlsManager {
    fn default() -> Self {
        Self::new()
    }
}

fn warn(message: impl AsRef<str>) {
    eprintln!("[media_keys] предупреждение: {}", message.as_ref());
}

fn map_control_event(event: MediaControlEvent) -> Option<MediaCommand> {
    match event {
        MediaControlEvent::Play => Some(MediaCommand::Play),
        MediaControlEvent::Pause => Some(MediaCommand::Pause),
        MediaControlEvent::Toggle => Some(MediaCommand::Toggle),
        MediaControlEvent::Next => Some(MediaCommand::Next),
        MediaControlEvent::Previous => Some(MediaCommand::Previous),
        MediaControlEvent::Stop => Some(MediaCommand::Stop),
        MediaControlEvent::SetPosition(MediaPosition(position)) => {
            Some(MediaCommand::SeekTo(position.as_secs_f32()))
        }
        MediaControlEvent::Seek(direction) => {
            let delta = match direction {
                SeekDirection::Forward => SEEK_STEP_SECS,
                SeekDirection::Backward => -SEEK_STEP_SECS,
            };
            Some(MediaCommand::SeekBy(delta))
        }
        MediaControlEvent::SeekBy(direction, duration) => {
            let secs = duration.as_secs_f32();
            let delta = match direction {
                SeekDirection::Forward => secs,
                SeekDirection::Backward => -secs,
            };
            Some(MediaCommand::SeekBy(delta))
        }
        _ => None,
    }
}

fn playback_update_due(
    state: PlaybackState,
    last_state: Option<PlaybackState>,
    last_progress_at: Option<Instant>,
    force_position_update: bool,
    now: Instant,
    interval: Duration,
) -> bool {
    if last_state != Some(state) || force_position_update {
        return true;
    }
    matches!(state, PlaybackState::Playing)
        && last_progress_at
            .map(|last| now.saturating_duration_since(last) >= interval)
            .unwrap_or(true)
}

/// Путь к уже существующей обложке трека в `{cache_dir}/covers/`.
pub fn cover_path_for_track(cache_dir: &Path, track: &Track) -> Option<PathBuf> {
    let path = crate::covers::cover_cache_path_in(cache_dir, track)?;
    path.is_file().then_some(path)
}

fn local_cover_url(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = absolute.to_str()?;
    let mut url = String::from("file://");
    for &byte in raw.as_bytes() {
        if byte == b'/'
            || byte == b'-'
            || byte == b'_'
            || byte == b'.'
            || byte == b'~'
            || byte.is_ascii_alphanumeric()
        {
            url.push(byte as char);
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TrackSource;

    #[test]
    fn maps_all_required_control_events_to_commands() {
        assert_eq!(
            map_control_event(MediaControlEvent::Play),
            Some(MediaCommand::Play)
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Pause),
            Some(MediaCommand::Pause)
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Toggle),
            Some(MediaCommand::Toggle)
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Next),
            Some(MediaCommand::Next)
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Previous),
            Some(MediaCommand::Previous)
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Stop),
            Some(MediaCommand::Stop)
        );
        assert_eq!(
            map_control_event(MediaControlEvent::SetPosition(MediaPosition(
                Duration::from_millis(1500)
            ))),
            Some(MediaCommand::SeekTo(1.5))
        );
        assert_eq!(
            map_control_event(MediaControlEvent::SeekBy(
                SeekDirection::Forward,
                Duration::from_secs(2)
            )),
            Some(MediaCommand::SeekBy(2.0))
        );
        assert_eq!(
            map_control_event(MediaControlEvent::SeekBy(
                SeekDirection::Backward,
                Duration::from_secs(2)
            )),
            Some(MediaCommand::SeekBy(-2.0))
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Seek(SeekDirection::Forward)),
            Some(MediaCommand::SeekBy(SEEK_STEP_SECS))
        );
        assert_eq!(
            map_control_event(MediaControlEvent::Seek(SeekDirection::Backward)),
            Some(MediaCommand::SeekBy(-SEEK_STEP_SECS))
        );
        assert_eq!(map_control_event(MediaControlEvent::Raise), None);
    }

    #[test]
    fn playback_updates_are_deduped_and_rate_limited() {
        let now = Instant::now();
        assert!(playback_update_due(
            PlaybackState::Playing,
            None,
            None,
            false,
            now,
            PROGRESS_UPDATE_INTERVAL
        ));
        assert!(!playback_update_due(
            PlaybackState::Playing,
            Some(PlaybackState::Playing),
            Some(now),
            false,
            now,
            PROGRESS_UPDATE_INTERVAL
        ));
        assert!(playback_update_due(
            PlaybackState::Playing,
            Some(PlaybackState::Playing),
            Some(now),
            false,
            now + PROGRESS_UPDATE_INTERVAL,
            PROGRESS_UPDATE_INTERVAL
        ));
        assert!(playback_update_due(
            PlaybackState::Paused,
            Some(PlaybackState::Playing),
            Some(now),
            false,
            now,
            PROGRESS_UPDATE_INTERVAL
        ));
        assert!(!playback_update_due(
            PlaybackState::Paused,
            Some(PlaybackState::Paused),
            Some(now),
            false,
            now + PROGRESS_UPDATE_INTERVAL,
            PROGRESS_UPDATE_INTERVAL
        ));
        assert!(playback_update_due(
            PlaybackState::Paused,
            Some(PlaybackState::Paused),
            Some(now),
            true,
            now,
            PROGRESS_UPDATE_INTERVAL
        ));
    }

    #[test]
    fn cached_cover_becomes_file_url_only_when_present() {
        let base = std::env::temp_dir().join(format!(
            "nmb-media-keys-cover-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let covers_dir = crate::cache::covers_dir(&base);
        std::fs::create_dir_all(&covers_dir).unwrap();
        let cover_path = covers_dir.join("yt123.png");
        std::fs::write(&cover_path, b"cover").unwrap();

        let track = Track {
            title: "T".to_owned(),
            artist: "A".to_owned(),
            album: String::new(),
            duration_secs: 10,
            source: TrackSource::YouTube("yt123".to_owned()),
            cover_art: None,
            cover_url: Some("https://example.com/cover.jpg".to_owned()),
        };
        let found = cover_path_for_track(&base, &track).unwrap();
        assert_eq!(found, cover_path);
        let url = local_cover_url(&found).unwrap();
        assert!(url.starts_with("file://"));
        assert!(url.ends_with("/covers/yt123.png"));

        let missing = Track {
            source: TrackSource::YouTube("missing".to_owned()),
            ..track
        };
        assert!(cover_path_for_track(&base, &missing).is_none());
        assert!(local_cover_url(&covers_dir.join("missing.png")).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}
