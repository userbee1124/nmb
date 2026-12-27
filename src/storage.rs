use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::models::Track;

/// Максимальное количество записей в истории прослушивания.
pub const MAX_HISTORY: usize = 50;

/// Пользовательский плейлист.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub tracks: Vec<Track>,
    /// Необязательное описание (для совместимости со старыми JSON).
    #[serde(default)]
    pub description: String,
    /// Необязательный путь/URL обложки плейлиста (для совместимости со старыми JSON).
    #[serde(default)]
    pub cover_path: Option<String>,
}

/// Каталог конфигурации/данных приложения: `~/.config/nmb` или аналог.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("NMB_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME") {
        if !config_home.is_empty() {
            return PathBuf::from(config_home).join("nmb");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config/nmb");
        }
    }
    std::env::temp_dir().join("nmb-config")
}

fn config_path_in(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

fn playlists_path_in(dir: &Path) -> PathBuf {
    dir.join("playlists.json")
}

fn history_path_in(dir: &Path) -> PathBuf {
    dir.join("history.json")
}

fn liked_path_in(dir: &Path) -> PathBuf {
    dir.join("liked.json")
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err(format!("Некорректный путь {}: нет родительского каталога", path.display()));
    };
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("Не удалось создать каталог {}: {err}", parent.display()))?;
    let json = serde_json::to_string_pretty(value)
        .map_err(|err| format!("Не удалось сериализовать {}: {err}", path.display()))?;
    let tmp_name = path
        .file_name()
        .map(|name| format!(".{}.tmp", name.to_string_lossy()))
        .unwrap_or_else(|| ".tmp".to_owned());
    let tmp_path = parent.join(tmp_name);
    std::fs::write(&tmp_path, json)
        .map_err(|err| format!("Не удалось записать {}: {err}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("Не удалось сохранить {}: {err}", path.display())
    })
}

fn load_config_from(dir: &Path) -> AppConfig {
    let mut config: AppConfig = read_json(&config_path_in(dir)).unwrap_or_default();
    if !config.volume.is_finite() {
        config.volume = 0.7;
    } else {
        config.volume = config.volume.clamp(0.0, 1.0);
    }
    config.cookies_browser = config
        .cookies_browser
        .map(|browser| browser.trim().to_owned())
        .filter(|browser| !browser.is_empty());
    config.cookies_file = config
        .cookies_file
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty());
    let mut search_history = Vec::new();
    for query in config.search_history {
        let query = query.trim();
        if query.is_empty() {
            continue;
        }
        let lower = query.to_lowercase();
        if search_history
            .iter()
            .any(|existing: &String| existing.to_lowercase() == lower)
        {
            continue;
        }
        search_history.push(query.to_owned());
        if search_history.len() >= crate::config::MAX_SEARCH_HISTORY {
            break;
        }
    }
    config.search_history = search_history;
    if !config.animation_speed.is_finite() {
        config.animation_speed = 1.0;
    }
    config.animation_speed = config.animation_speed.clamp(0.5, 2.5);
    if !config.ui_scale.is_finite() {
        config.ui_scale = 1.0;
    }
    config.ui_scale = config.ui_scale.clamp(0.8, 1.5);
    config.theme.sanitize();
    for theme in &mut config.custom_themes {
        theme.sanitize();
    }
    config
}

fn save_config_to(dir: &Path, config: &AppConfig) -> Result<(), String> {
    write_json_atomic(&config_path_in(dir), config)
}

fn load_playlists_from(dir: &Path) -> Vec<Playlist> {
    read_json(&playlists_path_in(dir)).unwrap_or_default()
}

fn save_playlists_to(dir: &Path, playlists: &[Playlist]) -> Result<(), String> {
    write_json_atomic(&playlists_path_in(dir), playlists)
}

fn load_history_from(dir: &Path) -> Vec<Track> {
    let mut history: Vec<Track> = read_json(&history_path_in(dir)).unwrap_or_default();
    truncate_history(&mut history);
    history
}

fn save_history_to(dir: &Path, history: &[Track]) -> Result<(), String> {
    write_json_atomic(&history_path_in(dir), history)
}

fn truncate_history(history: &mut Vec<Track>) {
    if history.len() > MAX_HISTORY {
        let excess = history.len() - MAX_HISTORY;
        history.drain(0..excess);
    }
}

/// Добавляет трек в историю без дублей подряд и ограничивает её 50 записями.
/// Возвращает `true`, если история изменилась.
pub fn push_history(history: &mut Vec<Track>, track: Track) -> bool {
    if history
        .last()
        .is_some_and(|previous| previous.source == track.source)
    {
        return false;
    }
    history.push(track);
    truncate_history(history);
    true
}

pub fn load_config() -> AppConfig {
    load_config_from(&config_dir())
}

pub fn save_config(config: &AppConfig) -> Result<(), String> {
    save_config_to(&config_dir(), config)
}

pub fn load_playlists() -> Vec<Playlist> {
    load_playlists_from(&config_dir())
}

pub fn save_playlists(playlists: &[Playlist]) -> Result<(), String> {
    save_playlists_to(&config_dir(), playlists)
}

pub fn load_history() -> Vec<Track> {
    load_history_from(&config_dir())
}

pub fn save_history(history: &[Track]) -> Result<(), String> {
    save_history_to(&config_dir(), history)
}

fn load_liked_from(dir: &Path) -> Vec<Track> {
    read_json(&liked_path_in(dir)).unwrap_or_default()
}

fn save_liked_to(dir: &Path, tracks: &[Track]) -> Result<(), String> {
    write_json_atomic(&liked_path_in(dir), tracks)
}

pub fn load_liked() -> Vec<Track> {
    load_liked_from(&config_dir())
}

pub fn save_liked(tracks: &[Track]) -> Result<(), String> {
    save_liked_to(&config_dir(), tracks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TrackSource;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "nmb-storage-{name}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn sample_track(source: TrackSource, title: &str) -> Track {
        Track {
            title: title.to_owned(),
            artist: "Artist".to_owned(),
            album: String::new(),
            duration_secs: 123,
            source,
            cover_art: Some(Arc::from(&b"cover"[..])),
            cover_url: Some("https://example.com/cover.jpg".to_owned()),
        }
    }

    #[test]
    fn config_roundtrip_and_corrupt_fallback() {
        let dir = temp_dir("config");
        let config = AppConfig {
            local_folders: vec![PathBuf::from("/music/one")],
            volume: 0.35,
            shuffle: true,
            repeat_one: true,
            cookies_browser: Some("firefox".to_owned()),
            cookies_file: Some("/tmp/cookies.txt".to_owned()),
            max_cache_mb: 128,
            theme: crate::theme::Theme::midnight(),
            custom_themes: vec![crate::theme::Theme {
                name: "Ocean".to_owned(),
                ..crate::theme::Theme::midnight()
            }],
            language: crate::i18n::Language::Ru,
            media_keys_enabled: false,
            ..AppConfig::default()
        };
        save_config_to(&dir, &config).unwrap();
        let loaded = load_config_from(&dir);
        assert_eq!(loaded.local_folders, config.local_folders);
        assert!((loaded.volume - 0.35).abs() < f32::EPSILON);
        assert!(loaded.shuffle);
        assert!(loaded.repeat_one);
        assert_eq!(loaded.cookies_browser.as_deref(), Some("firefox"));
        assert_eq!(loaded.cookies_file, config.cookies_file);
        assert_eq!(loaded.max_cache_mb, 128);
        assert_eq!(loaded.theme, config.theme);
        assert_eq!(loaded.custom_themes, config.custom_themes);
        assert_eq!(loaded.custom_themes[0].name(), "Ocean");
        assert_eq!(loaded.language, crate::i18n::Language::Ru);
        assert!(!loaded.media_keys_enabled);

        std::fs::write(config_path_in(&dir), b"{broken json").unwrap();
        let fallback = load_config_from(&dir);
        assert!((fallback.volume - 0.7).abs() < f32::EPSILON);
        assert!(fallback.local_folders.is_empty());
        assert_eq!(fallback.max_cache_mb, crate::config::DEFAULT_YOUTUBE_CACHE_MAX_MB);
        assert_eq!(fallback.theme, crate::theme::Theme::mellow_dark());
        assert!(fallback.custom_themes.is_empty());
        assert_eq!(fallback.language, crate::i18n::Language::En);
        assert!(fallback.media_keys_enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playlists_roundtrip_all_sources() {
        let dir = temp_dir("playlists");
        let playlists = vec![Playlist {
            id: "pl-1".to_owned(),
            name: "Mix".to_owned(),
            tracks: vec![
                sample_track(TrackSource::Local(PathBuf::from("/music/a.mp3")), "Local"),
                sample_track(
                    TrackSource::SoundCloud {
                        id: "123".to_owned(),
                        url: "https://soundcloud.com/a/b".to_owned(),
                    },
                    "SC",
                ),
                sample_track(TrackSource::YouTube("dQw4w9WgXcQ".to_owned()), "YT"),
            ],
            description: "Late night mix".to_owned(),
            cover_path: Some("/covers/mix.png".to_owned()),
        }];
        save_playlists_to(&dir, &playlists).unwrap();
        let loaded = load_playlists_from(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "Mix");
        assert_eq!(loaded[0].description, "Late night mix");
        assert_eq!(loaded[0].cover_path.as_deref(), Some("/covers/mix.png"));
        assert_eq!(loaded[0].tracks.len(), 3);
        assert_eq!(loaded[0].tracks[0].source, playlists[0].tracks[0].source);
        assert_eq!(loaded[0].tracks[1].source, playlists[0].tracks[1].source);
        assert_eq!(loaded[0].tracks[2].source, playlists[0].tracks[2].source);
        assert_eq!(
            loaded[0].tracks[0].cover_url.as_deref(),
            Some("https://example.com/cover.jpg")
        );
        assert!(loaded[0].tracks[0].cover_art.is_none());

        std::fs::write(playlists_path_in(&dir), b"not json").unwrap();
        assert!(load_playlists_from(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_playlist_json_defaults_description_and_cover_path() {
        let legacy = r#"[{"id":"pl-old","name":"Old","tracks":[]}]"#;
        let loaded: Vec<Playlist> = serde_json::from_str(legacy).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "pl-old");
        assert!(loaded[0].description.is_empty());
        assert!(loaded[0].cover_path.is_none());
    }

    #[test]
    fn history_dedupes_consecutive_and_limits_to_50() {
        let dir = temp_dir("history");
        let mut history = Vec::new();
        for index in 0..60 {
            let track = sample_track(
                TrackSource::Local(PathBuf::from(format!("/music/{index}.mp3"))),
                &format!("Track {index}"),
            );
            assert!(push_history(&mut history, track));
        }
        assert_eq!(history.len(), MAX_HISTORY);
        assert_eq!(history.first().unwrap().title, "Track 10");
        assert_eq!(history.last().unwrap().title, "Track 59");

        let duplicate = history.last().unwrap().clone();
        assert!(!push_history(&mut history, duplicate));
        assert_eq!(history.len(), MAX_HISTORY);

        save_history_to(&dir, &history).unwrap();
        let loaded = load_history_from(&dir);
        assert_eq!(loaded.len(), MAX_HISTORY);
        assert_eq!(loaded.last().unwrap().source, history.last().unwrap().source);

        std::fs::write(history_path_in(&dir), b"[] broken").unwrap();
        assert!(load_history_from(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
