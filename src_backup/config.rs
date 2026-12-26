use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::theme::Theme;

/// Лимит кэша YouTube по умолчанию (в мегабайтах).
pub const DEFAULT_YOUTUBE_CACHE_MAX_MB: u64 = 512;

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
    #[serde(default)]
    pub custom_themes: Vec<Theme>,
    #[serde(default)]
    pub language: Language,
    #[serde(default = "default_true")]
    pub media_keys_enabled: bool,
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
            custom_themes: Vec::new(),
            language: Language::default(),
            media_keys_enabled: true,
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
    }
}
