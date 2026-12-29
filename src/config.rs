use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::theme::Theme;

/// Лимит кэша YouTube по умолчанию (в мегабайтах).
pub const DEFAULT_YOUTUBE_CACHE_MAX_MB: u64 = 512;
/// Максимум уникальных запросов в истории поиска.
pub const MAX_SEARCH_HISTORY: usize = 20;

fn default_volume() -> f32 {
    0.7
}

fn default_true() -> bool {
    true
}

fn default_max_cache_mb() -> u64 {
    std::env::var("NMB_YOUTUBE_CACHE_MAX_MB")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_YOUTUBE_CACHE_MAX_MB)
}

fn default_animation_speed() -> f32 {
    1.0
}

fn default_ui_scale() -> f32 {
    1.0
}

/// Доступные пресеты масштаба интерфейса.
pub const UI_SCALE_OPTIONS: [f32; 4] = [0.9, 1.0, 1.15, 1.25];

/// Режим микро-анимаций интерфейса.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnimationsMode {
    #[default]
    On,
    Reduced,
    Off,
}

/// Фильтр источников на вкладке Home.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HomeSourceFilter {
    #[default]
    All,
    Local,
    YouTube,
    SoundCloud,
}

/// Режим передачи cookies для YouTube (значения самих cookies не хранятся).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YoutubeCookiesMode {
    #[default]
    Off,
    File,
    Browser,
}

/// Настройки приложения, сохраняемые в `config.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub local_folders: Vec<PathBuf>,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat_one: bool,
    #[serde(default)]
    pub cookies_mode: YoutubeCookiesMode,
    #[serde(default)]
    pub cookies_browser: Option<String>,
    #[serde(default)]
    pub cookies_file: Option<String>,
    #[serde(default = "default_max_cache_mb")]
    pub max_cache_mb: u64,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub custom_themes: Vec<Theme>,
    #[serde(default)]
    pub language: Language,
    #[serde(default = "default_true")]
    pub media_keys_enabled: bool,
    /// Видимость разделов левого сайдбара (старые конфиги получают true).
    #[serde(default = "default_true")]
    pub sidebar_show_home: bool,
    #[serde(default = "default_true")]
    pub sidebar_show_library: bool,
    #[serde(default = "default_true")]
    pub sidebar_show_youtube: bool,
    #[serde(default = "default_true")]
    pub sidebar_show_soundcloud: bool,
    #[serde(default = "default_true")]
    pub sidebar_show_queue: bool,
    #[serde(default = "default_true")]
    pub sidebar_show_playlists: bool,
    #[serde(default = "default_true")]
    pub sidebar_show_history: bool,
    /// История последних поисковых запросов (до 20 уникальных).
    #[serde(default)]
    pub search_history: Vec<String>,
    /// Режим микро-анимаций (старые конфиги получают On).
    #[serde(default)]
    pub animations: AnimationsMode,
    /// Скорость/интенсивность анимаций (0.5..=2.5, 1.0 — обычная).
    #[serde(default = "default_animation_speed")]
    pub animation_speed: f32,
    /// Масштаб интерфейса (zoom factor egui, 1.0 — базовый).
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    /// Показывать автоматический плейлист «Liked».
    #[serde(default = "default_true")]
    pub show_liked_playlist: bool,
    /// Показывать автоматический плейлист «Cached».
    #[serde(default = "default_true")]
    pub show_cached_playlist: bool,
    /// Левый сайдбар свёрнут (скрыт полностью).
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Выбранный источник на Home (All / Local / YouTube / SoundCloud).
    #[serde(default)]
    pub home_source_filter: HomeSourceFilter,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            local_folders: Vec::new(),
            volume: default_volume(),
            shuffle: false,
            repeat_one: false,
            cookies_mode: YoutubeCookiesMode::Off,
            cookies_browser: None,
            cookies_file: None,
            max_cache_mb: default_max_cache_mb(),
            theme: Theme::default(),
            custom_themes: Vec::new(),
            language: Language::default(),
            media_keys_enabled: true,
            sidebar_show_home: true,
            sidebar_show_library: true,
            sidebar_show_youtube: true,
            sidebar_show_soundcloud: true,
            sidebar_show_queue: true,
            sidebar_show_playlists: true,
            sidebar_show_history: true,
            search_history: Vec::new(),
            animations: AnimationsMode::On,
            animation_speed: default_animation_speed(),
            ui_scale: default_ui_scale(),
            show_liked_playlist: true,
            show_cached_playlist: true,
            sidebar_collapsed: false,
            home_source_filter: HomeSourceFilter::All,
        }
    }
}

impl AppConfig {
    /// Общий базовый каталог кэша (внутри — `soundcloud/`, `youtube/`, `covers/`).
    pub fn cache_dir(&self) -> PathBuf {
        crate::cache::default_cache_dir()
    }

    /// Каталог для скачанных аудиопотоков YouTube.
    pub fn youtube_cache_dir(&self) -> PathBuf {
        std::env::var_os("NMB_YOUTUBE_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.cache_dir().join("youtube"))
    }

    /// Базовый каталог кэша SoundCloud (внутри создаётся подпапка `soundcloud`).
    pub fn soundcloud_cache_root(&self) -> PathBuf {
        std::env::var_os("NMB_SOUNDCLOUD_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.cache_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_config_defaults_media_keys_enabled_true() {
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert!(legacy.media_keys_enabled);

        let disabled: AppConfig =
            serde_json::from_str(r#"{"media_keys_enabled":false}"#).unwrap();
        assert!(!disabled.media_keys_enabled);

        assert!(legacy.sidebar_show_home);
        assert!(legacy.sidebar_show_library);
        assert!(legacy.sidebar_show_youtube);
        assert!(legacy.sidebar_show_soundcloud);
        assert!(legacy.sidebar_show_queue);
        assert!(legacy.sidebar_show_playlists);
        assert!(legacy.sidebar_show_history);
        let custom: AppConfig =
            serde_json::from_str(r#"{"sidebar_show_home":false,"sidebar_show_queue":false}"#)
                .unwrap();
        assert!(!custom.sidebar_show_home);
        assert!(!custom.sidebar_show_queue);
        assert!(custom.sidebar_show_library);

        assert_eq!(legacy.cookies_mode, YoutubeCookiesMode::Off);
        let legacy_cookies: AppConfig = serde_json::from_str(
            r#"{"cookies_browser":"firefox","cookies_file":"/tmp/cookies.txt"}"#,
        )
        .unwrap();
        assert_eq!(legacy_cookies.cookies_mode, YoutubeCookiesMode::Off);
        assert_eq!(legacy_cookies.cookies_browser.as_deref(), Some("firefox"));
        assert_eq!(legacy_cookies.cookies_file.as_deref(), Some("/tmp/cookies.txt"));
        let file_mode: AppConfig = serde_json::from_str(
            r#"{"cookies_mode":"file","cookies_file":"/tmp/cookies.txt"}"#,
        )
        .unwrap();
        assert_eq!(file_mode.cookies_mode, YoutubeCookiesMode::File);
        let serialized = serde_json::to_string(&file_mode).unwrap();
        assert!(serialized.contains("\"cookies_mode\":\"file\""));

        assert!(legacy.search_history.is_empty());
        let history: AppConfig =
            serde_json::from_str(r#"{"search_history":["daft punk","jazz"]}"#).unwrap();
        assert_eq!(history.search_history, vec!["daft punk", "jazz"]);

        assert_eq!(legacy.animations, AnimationsMode::On);
        assert!((legacy.animation_speed - 1.0).abs() < f32::EPSILON);
        assert!((legacy.ui_scale - 1.0).abs() < f32::EPSILON);
        let reduced: AppConfig =
            serde_json::from_str(r#"{"animations":"reduced","animation_speed":1.5}"#).unwrap();
        assert_eq!(reduced.animations, AnimationsMode::Reduced);
        assert!((reduced.animation_speed - 1.5).abs() < f32::EPSILON);
        let scaled: AppConfig = serde_json::from_str(r#"{"ui_scale":1.25}"#).unwrap();
        assert!((scaled.ui_scale - 1.25).abs() < f32::EPSILON);
        assert!(legacy.show_liked_playlist);
        assert!(legacy.show_cached_playlist);
        let hidden: AppConfig = serde_json::from_str(
            r#"{"show_liked_playlist":false,"show_cached_playlist":false}"#,
        )
        .unwrap();
        assert!(!hidden.show_liked_playlist);
        assert!(!hidden.show_cached_playlist);
        assert!(!legacy.sidebar_collapsed);
        let collapsed: AppConfig =
            serde_json::from_str(r#"{"sidebar_collapsed":true}"#).unwrap();
        assert!(collapsed.sidebar_collapsed);
        assert_eq!(legacy.home_source_filter, HomeSourceFilter::All);
        let yt_filter: AppConfig =
            serde_json::from_str(r#"{"home_source_filter":"youtube"}"#).unwrap();
        assert_eq!(yt_filter.home_source_filter, HomeSourceFilter::YouTube);
        let sc_filter: AppConfig =
            serde_json::from_str(r#"{"home_source_filter":"soundcloud"}"#).unwrap();
        assert_eq!(sc_filter.home_source_filter, HomeSourceFilter::SoundCloud);
        let local_filter: AppConfig =
            serde_json::from_str(r#"{"home_source_filter":"local"}"#).unwrap();
        assert_eq!(local_filter.home_source_filter, HomeSourceFilter::Local);
    }
}
