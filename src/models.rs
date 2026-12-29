use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::i18n::{self, Language};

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
    /// Альбом (для локальных файлов из тегов; пустая строка для старых JSON).
    #[serde(default)]
    pub album: String,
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

/// Источник публичного плейлиста сообщества.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlaylistSource {
    YouTube,
    SoundCloud,
}

/// Карточка публичного плейлиста для полки Community Playlists.
#[derive(Clone, Debug)]
pub struct CommunityPlaylist {
    pub id: String,
    pub title: String,
    pub author: String,
    pub source: PlaylistSource,
    pub url: String,
    pub track_count: Option<u64>,
    pub views: Option<u64>,
    pub cover_urls: Vec<String>,
}

/// Активная вкладка приложения.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Library,
    Home,
    YouTube,
    SoundCloud,
    Queue,
    Playlists,
    History,
    Settings,
}

impl Tab {
    /// Заголовок вкладки на английском (для совместимости).
    #[allow(dead_code)]
    pub fn title(self) -> &'static str {
        self.title_for(Language::En)
    }

    /// Локализованный заголовок вкладки.
    pub fn title_for(self, lang: Language) -> &'static str {
        let t = i18n::tr(lang);
        match self {
            Tab::Library => t.tab_local,
            Tab::Home => t.tab_home,
            Tab::YouTube => t.tab_youtube,
            Tab::SoundCloud => t.tab_soundcloud,
            Tab::Queue => t.tab_queue,
            Tab::Playlists => t.tab_playlists,
            Tab::History => t.tab_history,
            Tab::Settings => t.tab_settings,
        }
    }

    /// Подсказка поиска на английском (для совместимости).
    #[allow(dead_code)]
    pub fn search_hint(self) -> &'static str {
        self.search_hint_for(Language::En)
    }

    /// Локализованная подсказка в строке поиска.
    pub fn search_hint_for(self, lang: Language) -> &'static str {
        let t = i18n::tr(lang);
        match self {
            Tab::Library => t.search_local,
            Tab::Home => t.search_home,
            Tab::YouTube => t.search_youtube,
            Tab::SoundCloud => t.search_soundcloud,
            Tab::Queue => t.search_queue,
            Tab::Playlists => t.search_playlists,
            Tab::History => t.search_history,
            Tab::Settings => t.search_settings,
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
