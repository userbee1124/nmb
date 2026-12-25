use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Источник аудиодорожки.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackSource {
    /// Локальный файл на диске.
    Local(PathBuf),
    /// YouTube-трек (ссылка или идентификатор видео).
    #[allow(dead_code)]
    YouTube(String),
    /// SoundCloud-трек: идентификатор и исходная ссылка.
    SoundCloud { id: String, url: String },
}

/// Одна музыкальная композиция.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub duration_secs: u32,
    pub source: TrackSource,
    /// Байты обложки (JPEG/PNG/…). В JSON не сохраняются: локальная
    /// обложка лениво читается через lofty только для текущего трека.
    #[serde(skip)]
    #[allow(dead_code)]
    pub cover_art: Option<Arc<[u8]>>,
    /// URL обложки SoundCloud/YouTube (для старых JSON отсутствует).
    #[serde(default)]
    pub cover_url: Option<String>,
}

/// Активная вкладка приложения.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Library,
    YouTube,
    SoundCloud,
    Queue,
    Playlists,
    History,
    Settings,
}

impl Tab {
    /// Заголовок вкладки в центральной области.
    pub fn title(self) -> &'static str {
        match self {
            Tab::Library => "Библиотека",
            Tab::YouTube => "YouTube",
            Tab::SoundCloud => "SoundCloud",
            Tab::Queue => "Очередь",
            Tab::Playlists => "Плейлисты",
            Tab::History => "История",
            Tab::Settings => "Настройки",
        }
    }

    /// Подсказка в строке поиска для текущей вкладки.
    pub fn search_hint(self) -> &'static str {
        match self {
            Tab::Library => "Поиск в библиотеке…",
            Tab::YouTube => "Вставьте ссылку на YouTube…",
            Tab::SoundCloud => "Поиск в SoundCloud…",
            Tab::Queue => "Поиск в очереди…",
            Tab::Playlists => "Название нового плейлиста…",
            Tab::History => "Поиск в истории…",
            Tab::Settings => "Настройки",
        }
    }
}

/// Состояние плеера, отделённое от кода отрисовки.
#[derive(Clone, Debug)]
pub struct PlayerState {
    /// Индекс текущего трека в плейлисте.
    pub current_track: Option<usize>,
    pub is_playing: bool,
    /// Текущая позиция воспроизведения в секундах.
    pub position_secs: f32,
    /// Громкость в диапазоне 0.0..=1.0.
    pub volume: f32,
    pub active_tab: Tab,
    pub playlist: Vec<Track>,
    /// Включать случайный выбор следующего трека.
    pub shuffle: bool,
    /// Повторять текущий трек после окончания.
    pub repeat_one: bool,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            current_track: None,
            is_playing: false,
            position_secs: 0.0,
            volume: 0.7,
            active_tab: Tab::Library,
            playlist: Vec::new(),
            shuffle: false,
            repeat_one: false,
        }
    }
}

/// Форматирует секунды в `MM:SS`.
pub fn format_time(secs: u32) -> String {
    let minutes = secs / 60;
    let seconds = secs % 60;
    format!("{minutes:02}:{seconds:02}")
}
