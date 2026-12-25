use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::theme::Theme;

/// Лимит кэша YouTube по умолчанию (в мегабайтах).
pub const DEFAULT_YOUTUBE_CACHE_MAX_MB: u64 = 512;

fn default_volume() -> f32 {
    0.7
}

fn default_max_cache_mb() -> u64 {
    std::env::var("NMB_YOUTUBE_CACHE_MAX_MB")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_YOUTUBE_CACHE_MAX_MB)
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
    pub cookies_browser: Option<String>,
    #[serde(default)]
    pub cookies_file: Option<PathBuf>,
    #[serde(default = "default_max_cache_mb")]
    pub max_cache_mb: u64,
    #[serde(default)]
    pub theme: Theme,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            local_folders: Vec::new(),
            volume: default_volume(),
            shuffle: false,
            repeat_one: false,
            cookies_browser: None,
            cookies_file: None,
            max_cache_mb: default_max_cache_mb(),
            theme: Theme::default(),
        }
    }
}

impl AppConfig {
    /// Каталог для скачанных аудиопотоков YouTube.
    pub fn youtube_cache_dir(&self) -> PathBuf {
        std::env::var_os("NMB_YOUTUBE_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_cache_base_dir().join("youtube"))
    }

    /// Базовый каталог кэша SoundCloud (внутри создаётся подпапка `soundcloud`).
    pub fn soundcloud_cache_root(&self) -> PathBuf {
        std::env::var_os("NMB_SOUNDCLOUD_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(default_cache_base_dir)
    }
}

fn default_cache_base_dir() -> PathBuf {
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(cache_home).join("nmb");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".cache/nmb");
    }
    std::env::temp_dir().join("nmb")
}
