#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::models::{Track, TrackSource};

fn is_yt_dlp_available() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join("yt-dlp").is_file())
}

fn run_yt_dlp(args: &[&str]) -> Result<String, String> {
    if !is_yt_dlp_available() {
        return Err("yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned());
    }

    eprintln!("[soundcloud][yt-dlp] команда: yt-dlp {}", args.join(" "));
    let output = Command::new("yt-dlp")
        .args(args)
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned()
            } else {
                format!("Не удалось запустить yt-dlp: {err}")
            }
        })?;

    if !output.status.success() {
        let stderr_all = String::from_utf8_lossy(&output.stderr).into_owned();
        eprintln!(
            "[soundcloud][yt-dlp] ошибка выхода ({}, code={:?}); stderr:\n{}",
            output.status,
            output.status.code(),
            stderr_all
        );
        let stderr = stderr_all.trim();
        return Err(if stderr.is_empty() {
            format!("yt-dlp завершился с ошибкой ({})", output.status)
        } else {
            format!("yt-dlp завершился с ошибкой ({}):\n{stderr}", output.status)
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn value_stringish(value: &serde_json::Value, key: &str) -> Option<String> {
    let field = value.get(key)?;
    if let Some(text) = field.as_str() {
        let text = text.trim();
        return (!text.is_empty()).then(|| text.to_owned());
    }
    if let Some(number) = field.as_i64() {
        return Some(number.to_string());
    }
    if let Some(number) = field.as_u64() {
        return Some(number.to_string());
    }
    None
}

fn value_duration(value: &serde_json::Value) -> Option<f64> {
    let raw = value.get("duration")?;
    let duration = raw
        .as_f64()
        .or_else(|| raw.as_str()?.trim().parse::<f64>().ok())?;
    (duration.is_finite() && duration > 0.0).then_some(duration)
}

fn extract_thumbnail(value: &serde_json::Value) -> Option<String> {
    if let Some(thumbnail) = value.get("thumbnail") {
        if let Some(url) = thumbnail.as_str() {
            let url = url.trim();
            if !url.is_empty() {
                return Some(url.to_owned());
            }
        }
        if let Some(url) = thumbnail
            .get("url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|url| !url.is_empty())
        {
            return Some(url.to_owned());
        }
    }
    let last = value.get("thumbnails")?.as_array()?.last()?;
    last.get("url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
}

fn entry_to_track(entry: &serde_json::Value) -> Option<Track> {
    if !entry.is_object() {
        return None;
    }
    let id = value_stringish(entry, "id")?;
    let title = value_stringish(entry, "title").unwrap_or_else(|| "Без названия".to_owned());
    let artist = value_stringish(entry, "artist")
        .or_else(|| value_stringish(entry, "uploader"))
        .unwrap_or_else(|| "SoundCloud".to_owned());
    let duration_secs = value_duration(entry)
        .map(|duration| duration.round() as u32)
        .unwrap_or(0);
    let url = value_stringish(entry, "webpage_url")
        .or_else(|| value_stringish(entry, "url"))
        .unwrap_or_default();

    Some(Track {
        title,
        artist,
        duration_secs,
        source: TrackSource::SoundCloud { id, url },
        cover_art: None,
        cover_url: extract_thumbnail(entry),
    })
}

fn parse_tracks(json: &str) -> Result<Vec<Track>, String> {
    let response: serde_json::Value = serde_json::from_str(json)
        .map_err(|err| format!("Не удалось разобрать ответ yt-dlp: {err}"))?;
    let Some(entries) = response.get("entries").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(entries.iter().filter_map(entry_to_track).collect())
}

/// Ищет треки в SoundCloud через `yt-dlp` без cookies.
pub fn search_tracks(query: String, limit: usize) -> Result<Vec<Track>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Пустой поисковый запрос".to_owned());
    }
    let limit = limit.clamp(1, 50);
    let target = format!("scsearch{limit}:{query}");
    let json = run_yt_dlp(&["--flat-playlist", "--no-warnings", "-J", &target])
        .map_err(|err| format!("Ошибка поиска SoundCloud (scsearch): {err}"))?;
    let mut tracks =
        parse_tracks(&json).map_err(|err| format!("Ошибка поиска SoundCloud (scsearch): {err}"))?;
    tracks.truncate(limit);
    Ok(tracks)
}

fn validate_sc_id(id: &str) -> Result<&str, String> {
    let id = id.trim();
    if id.is_empty()
        || id == "."
        || id == ".."
        || id.contains('/')
        || id.contains('\\')
    {
        return Err("Не указан корректный ID трека SoundCloud".to_owned());
    }
    Ok(id)
}

/// Скачивает аудио SoundCloud в `{cache_dir}/soundcloud/sc_{id}.mp3` без cookies.
pub fn download_to_cache(id: &str, url: &str, cache_dir: &Path) -> Result<PathBuf, String> {
    let id = validate_sc_id(id)?;
    let sc_dir = cache_dir.join("soundcloud");
    let target = sc_dir.join(format!("sc_{id}.mp3"));

    if let Ok(metadata) = std::fs::metadata(&target) {
        if metadata.is_file() && metadata.len() > 0 {
            return Ok(target);
        }
        let _ = std::fs::remove_file(&target);
    }

    let url = url.trim();
    if url.is_empty() {
        return Err("Не указана ссылка на трек SoundCloud".to_owned());
    }
    if !is_yt_dlp_available() {
        return Err("yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned());
    }
    std::fs::create_dir_all(&sc_dir)
        .map_err(|err| format!("Не удалось создать каталог кэша {}: {err}", sc_dir.display()))?;

    let template = sc_dir
        .join(format!("sc_{id}.%(ext)s"))
        .to_string_lossy()
        .into_owned();
    let args = [
        "--no-playlist",
        "--no-progress",
        "--force-overwrites",
        "-f",
        "bestaudio",
        "-x",
        "--audio-format",
        "mp3",
        "--audio-quality",
        "0",
        "-o",
        template.as_str(),
        url,
    ];
    run_yt_dlp(&args).map_err(|err| format!("Не удалось скачать аудио SoundCloud: {err}"))?;

    let metadata = std::fs::metadata(&target)
        .map_err(|err| format!("Файл кэша SoundCloud {} не найден: {err}", target.display()))?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(format!(
            "yt-dlp завершился успешно, но файл кэша SoundCloud {} пуст",
            target.display()
        ));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_soundcloud_entries_safely() {
        assert!(parse_tracks("{}").unwrap().is_empty());
        assert!(parse_tracks(r#"{"entries": null}"#).unwrap().is_empty());

        let json = r#"{
            "entries": [
                {"id": 123, "title": "Track", "uploader": "Artist", "duration": 95, "webpage_url": "https://soundcloud.com/a/b"},
                {"id": "456", "title": "Second", "artist": "Other", "duration": "12.5", "url": "https://soundcloud.com/c/d"},
                {"title": "No ID"},
                null,
                "broken"
            ]
        }"#;
        let tracks = parse_tracks(json).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "Track");
        assert_eq!(tracks[0].artist, "Artist");
        assert_eq!(tracks[0].duration_secs, 95);
        match &tracks[0].source {
            TrackSource::SoundCloud { id, url } => {
                assert_eq!(id, "123");
                assert_eq!(url, "https://soundcloud.com/a/b");
            }
            _ => panic!("неожиданный источник трека"),
        }
        assert_eq!(tracks[1].duration_secs, 13);
    }

    #[test]
    fn cache_hit_returns_existing_mp3() {
        let dir = std::env::temp_dir().join(format!(
            "nmb-soundcloud-cache-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let sc_dir = dir.join("soundcloud");
        std::fs::create_dir_all(&sc_dir).unwrap();
        let cached = sc_dir.join("sc_123.mp3");
        std::fs::write(&cached, b"audio").unwrap();

        let result = download_to_cache("123", "https://soundcloud.com/a/b", &dir).unwrap();
        assert_eq!(result, cached);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Подбирает размер превью SoundCloud вместо оригинальной обложки:
/// для небольших превью — компактный `t300x300`, для крупных — `t500x500`.
/// Для не-sndcdn URL возвращает исходный адрес без изменений.
pub fn cover_url_for_size(url: &str, full: bool) -> String {
    let url = url.trim();
    if url.is_empty() || !url.contains("sndcdn.com") {
        return url.to_owned();
    }
    let (base, suffix) = match url.split_once('?') {
        Some((base, query)) => (base, format!("?{query}")),
        None => (url, String::new()),
    };
    let Some(slash) = base.rfind('/') else {
        return url.to_owned();
    };
    let file = &base[slash + 1..];
    let Some(dot) = file.rfind('.') else {
        return url.to_owned();
    };
    let stem = &file[..dot];
    let Some(dash) = stem.rfind('-') else {
        return url.to_owned();
    };
    let token = &stem[dash + 1..];
    let known = matches!(
        token,
        "original" | "large" | "small" | "tiny" | "mini" | "badge" | "crop"
    ) || (token.starts_with('t') && token.contains('x'));
    if !known {
        return url.to_owned();
    }
    let replacement = if full { "t500x500" } else { "t300x300" };
    format!(
        "{}{}-{}{}{}",
        &base[..slash + 1],
        &stem[..dash],
        replacement,
        &file[dot..],
        suffix
    )
}
