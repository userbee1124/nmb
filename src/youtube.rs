// Модуль YouTube ещё интегрируется в UI; публичный API используется тестами и будущими экранами.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

use crate::models::{Track, TrackSource};

/// Конфигурация cookies для yt-dlp.
#[derive(Clone, Debug)]
pub struct YtDlpCookies {
    /// Использовать cookies из браузера (None, "firefox", "chrome", "brave", "edge")
    pub cookies_browser: Option<String>,
    /// Путь к файлу cookies.txt
    pub cookies_file: Option<PathBuf>,
    /// Fallback-клиент для yt-dlp
    pub player_client_fallback: bool,
}

impl Default for YtDlpCookies {
    fn default() -> Self {
        Self {
            cookies_browser: None,
            cookies_file: None,
            player_client_fallback: false,
        }
    }
}

/// Собирает полную команду для `yt-dlp`: базовые флаги, cookies и аргументы шага.
///
/// `--cookies` добавляется только для существующего непустого файла,
/// а `--cookies-from-browser` — только если браузер выбран явно.
pub fn build_yt_dlp_args(cookies: &YtDlpCookies, args: &[&str]) -> Vec<String> {
    let mut full_args = vec!["--no-warnings".to_owned()];

    if let Some(path) = cookies.cookies_file.as_ref() {
        let path_text = path.to_string_lossy();
        if !path.as_os_str().is_empty() && !path_text.trim().is_empty() && path.is_file() {
            full_args.push("--cookies".to_owned());
            full_args.push(path_text.into_owned());
        }
    }

    if let Some(browser) = cookies.cookies_browser.as_deref().map(str::trim) {
        if !browser.is_empty() {
            full_args.push("--cookies-from-browser".to_owned());
            full_args.push(browser.to_owned());
        }
    }

    full_args.extend(args.iter().map(|arg| (*arg).to_owned()));
    full_args
}

/// Дополнительные клиенты YouTube, которые пробуем только после bot check.
const PLAYER_CLIENT_FALLBACKS: &[&str] = &[
    "youtube:player_client=android,web_safari",
    "youtube:player_client=tv_embedded",
];

fn build_yt_dlp_args_with_extractor(
    cookies: &YtDlpCookies,
    args: &[&str],
    extractor_args: Option<&str>,
) -> Vec<String> {
    let mut full_args = build_yt_dlp_args(cookies, &[]);
    if let Some(extractor_args) = extractor_args {
        full_args.push("--extractor-args".to_owned());
        full_args.push(extractor_args.to_owned());
    }
    full_args.extend(args.iter().map(|arg| (*arg).to_owned()));
    full_args
}

fn cookie_source_description(cookies: &YtDlpCookies) -> String {
    let mut sources = Vec::new();

    if let Some(path) = cookies.cookies_file.as_ref() {
        let path_text = path.to_string_lossy();
        if !path.as_os_str().is_empty() && !path_text.trim().is_empty() && path.is_file() {
            sources.push(format!("файл cookies ({})", path.display()));
        }
    }

    if let Some(browser) = cookies.cookies_browser.as_deref().map(str::trim) {
        if !browser.is_empty() {
            sources.push(format!("браузер {browser}"));
        }
    }

    if sources.is_empty() {
        "ничего (cookies не заданы)".to_owned()
    } else {
        sources.join(" + ")
    }
}

fn is_bot_check(stderr: &str) -> bool {
    stderr.contains("Sign in to confirm you're not a bot")
}

fn format_yt_dlp_failure(
    cookies: &YtDlpCookies,
    status: std::process::ExitStatus,
    stderr_all: &str,
    attempted_fallbacks: usize,
    bot_check: bool,
) -> String {
    let stderr = stderr_all.trim();
    let mut message = if bot_check {
        let cookies_label = cookie_source_description(cookies);
        let fallback_note = if attempted_fallbacks > 0 {
            let tried = PLAYER_CLIENT_FALLBACKS
                .iter()
                .take(attempted_fallbacks)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            format!("; также пробовались extractor_args: {tried}")
        } else {
            "; extractor_args fallback не применялся".to_owned()
        };
        format!(
            "yt-dlp: Sign in to confirm you're not a bot. Способ cookies: {cookies_label}{fallback_note}. \
             Обновите yt-dlp командой `yt-dlp -U` или задайте cookies в настройках вкладки YouTube \
             (браузер / cookies.txt)."
        )
    } else {
        format!("yt-dlp завершился с ошибкой ({status})")
    };

    if stderr.is_empty() {
        message.push_str("\nstderr пуст");
    } else {
        message.push_str("\nstderr:\n");
        message.push_str(stderr);
    }
    message
}

/// Запускает `yt-dlp` общим путём с cookies и retry только при bot check.
fn run_yt_dlp_output(cookies: &YtDlpCookies, args: &[&str]) -> Result<Output, String> {
    if !is_yt_dlp_available() {
        return Err("yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned());
    }

    let total_attempts = 1 + PLAYER_CLIENT_FALLBACKS.len();
    for attempt in 0..total_attempts {
        let extractor_args = attempt
            .checked_sub(1)
            .map(|fallback_index| PLAYER_CLIENT_FALLBACKS[fallback_index]);
        let full_args = build_yt_dlp_args_with_extractor(cookies, args, extractor_args);
        eprintln!("[yt-dlp] команда: yt-dlp {}", full_args.join(" "));

        let output = Command::new("yt-dlp")
            .args(&full_args)
            .output()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    "yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned()
                } else {
                    format!("Не удалось запустить yt-dlp: {err}")
                }
            })?;

        if output.status.success() {
            return Ok(output);
        }

        let stderr_all = String::from_utf8_lossy(&output.stderr).into_owned();
        eprintln!(
            "[yt-dlp] ошибка выхода ({}, code={:?}); stderr:\n{}",
            output.status,
            output.status.code(),
            stderr_all
        );

        let bot_check = is_bot_check(stderr_all.trim());
        if bot_check && attempt + 1 < total_attempts {
            let next_fallback = PLAYER_CLIENT_FALLBACKS[attempt];
            eprintln!(
                "[yt-dlp] bot check, повторяю с extractor_args: {next_fallback}"
            );
            continue;
        }

        return Err(format_yt_dlp_failure(
            cookies,
            output.status,
            &stderr_all,
            attempt,
            bot_check,
        ));
    }

    unreachable!("цикл попыток yt-dlp всегда возвращает результат")
}

/// Проверяет, есть ли исполняемый файл `yt-dlp` в `PATH`.
pub fn is_yt_dlp_available() -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join("yt-dlp").is_file())
}

/// Проверяет, что строка похожа на 11-символьный ID видео YouTube.
fn is_video_id(candidate: &str) -> bool {
    candidate.len() == 11
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Достаёт значение query-параметра по ключу (без URL-декодирования:
/// ID YouTube состоят только из ASCII-символов).
fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

/// Вытаскивает ID видео из ссылки YouTube (`youtube.com/watch?v=...`,
/// `youtu.be/...`, `music.youtube.com/...`, `shorts/...`, `embed/...`, `live/...`)
/// или возвращает саму строку, если введён корректный ID.
pub fn extract_video_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_video_id(trimmed) {
        return Some(trimmed.to_owned());
    }

    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let (host_part, rest) = without_scheme
        .split_once('/')
        .unwrap_or((without_scheme, ""));
    let host = host_part
        .rsplit('@')
        .next()
        .unwrap_or(host_part)
        .split(':')
        .next()
        .unwrap_or(host_part)
        .to_ascii_lowercase();

    let is_youtube_host = matches!(
        host.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"
    );
    let is_short_host = matches!(host.as_str(), "youtu.be" | "www.youtu.be");

    if is_short_host {
        let candidate = rest.split(['/', '?', '#']).next().unwrap_or("");
        return is_video_id(candidate).then(|| candidate.to_owned());
    }

    if !is_youtube_host {
        return None;
    }

    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.split('#').next().unwrap_or(path);

    if path == "watch" || path.trim_end_matches('/') == "watch" {
        let candidate = query_param(query, "v").unwrap_or("");
        return is_video_id(candidate).then(|| candidate.to_owned());
    }

    for prefix in ["shorts/", "embed/", "live/", "v/"] {
        if let Some(tail) = path.strip_prefix(prefix) {
            let candidate = tail.split(['/', '?', '#']).next().unwrap_or("");
            return is_video_id(candidate).then(|| candidate.to_owned());
        }
    }

    None
}

/// Запускает `yt-dlp` с аргументами и возвращает stdout либо понятную ошибку.
fn run_yt_dlp(cookies: &YtDlpCookies, args: &[&str]) -> Result<String, String> {
    let output = run_yt_dlp_output(cookies, args)?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if stdout.is_empty() {
        return Err("yt-dlp вернул пустой ответ".to_owned());
    }
    Ok(stdout)
}

fn value_string(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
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
    let video_id = value_string(entry, "id")?;
    let title = value_string(entry, "title").unwrap_or_else(|| "Без названия".to_owned());
    let artist = value_string(entry, "artist")
        .or_else(|| value_string(entry, "uploader"))
        .or_else(|| value_string(entry, "channel"))
        .unwrap_or_else(|| "YouTube".to_owned());
    let duration_secs = value_duration(entry)
        .map(|duration| duration.round() as u32)
        .unwrap_or(0);

    Some(Track {
        title,
        artist,
        duration_secs,
        source: TrackSource::YouTube(video_id),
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

/// Ищет треки на YouTube через `yt-dlp` (плоский список без загрузки видео).
pub fn search_tracks(
    query: String,
    limit: usize,
    cookies: &YtDlpCookies,
) -> Result<Vec<Track>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Пустой поисковый запрос".to_owned());
    }
    let limit = limit.clamp(1, 50);
    let target = format!("ytsearch{limit}:{query}");
    let json = run_yt_dlp(cookies, &["--flat-playlist", "-J", &target])
        .map_err(|err| format!("Ошибка поиска YouTube (ytsearch): {err}"))?;
    let mut tracks =
        parse_tracks(&json).map_err(|err| format!("Ошибка поиска YouTube (ytsearch): {err}"))?;
    tracks.truncate(limit);
    Ok(tracks)
}

/// Получает список похожих треков из радиоплейлиста YouTube (`list=RD...`).
pub fn fetch_related(
    video_id: &str,
    limit: usize,
    cookies: &YtDlpCookies,
) -> Result<Vec<Track>, String> {
    let video_id = video_id.trim();
    if video_id.is_empty() {
        return Err("Не указан ID видео".to_owned());
    }
    let limit = limit.clamp(1, 50);
    let url = format!("https://www.youtube.com/watch?v={video_id}&list=RD{video_id}");
    let json = run_yt_dlp(cookies, &["--flat-playlist", "-J", &url])
        .map_err(|err| format!("Не удалось загрузить похожие треки: {err}"))?;
    let tracks =
        parse_tracks(&json).map_err(|err| format!("Не удалось загрузить похожие треки: {err}"))?;

    let tracks: Vec<Track> = tracks
        .into_iter()
        .filter(|track| !matches!(&track.source, TrackSource::YouTube(id) if id == video_id))
        .take(limit)
        .collect();

    if tracks.is_empty() {
        return Err(format!("Похожих треков для {video_id} не найдено"));
    }
    Ok(tracks)
}

/// Получает прямую ссылку на лучший аудиопоток для видео.
pub fn resolve_audio_url(video_id: &str, cookies: &YtDlpCookies) -> Result<String, String> {
    let video_id = video_id.trim();
    if video_id.is_empty() {
        return Err("Не указан ID видео".to_owned());
    }
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    let stdout = run_yt_dlp(cookies, &["-f", "bestaudio", "-g", &url])
        .map_err(|err| format!("Не удалось получить аудиопоток: {err}"))?;
    let audio_url = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if audio_url.is_empty() {
        return Err("Не удалось получить аудиопоток: yt-dlp не вернул ссылку".to_owned());
    }
    Ok(audio_url.to_owned())
}

/// Ищет уже скачанный непустой MP3-файл `{video_id}.mp3` в кэше.
/// Старые пустые файлы и неподдерживаемые `.webm` этого видео удаляются.
fn find_cached_audio(cache_dir: &Path, video_id: &str) -> Option<PathBuf> {
    let prefix = format!("{video_id}.");
    let expected_name = format!("{video_id}.mp3");
    let entries = std::fs::read_dir(cache_dir).ok()?;
    let mut cached = None;

    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }

        if metadata.len() == 0 || name.ends_with(".webm") {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if name == expected_name && cached.is_none() {
            cached = Some(path);
        }
    }

    cached
}

fn validate_cache_video_id(video_id: &str) -> Result<&str, String> {
    let video_id = video_id.trim();
    if video_id.is_empty()
        || video_id == "."
        || video_id == ".."
        || video_id.contains('/')
        || video_id.contains('\\')
    {
        return Err("Не указан корректный ID видео YouTube".to_owned());
    }
    Ok(video_id)
}

/// Скачивает аудиопоток YouTube в `{cache_dir}/{video_id}.<ext>`.
///
/// Если непустой файл для этого видео уже есть в кэше, сразу возвращает его
/// путь без вызова `yt-dlp`. Функция блокирующая — из UI её нужно вызывать
/// в фоновом потоке.
pub fn download_to_cache(
    video_id: &str,
    cache_dir: &Path,
    cookies: &YtDlpCookies,
) -> Result<PathBuf, String> {
    let video_id = validate_cache_video_id(video_id)?;
    if let Some(cached) = find_cached_audio(cache_dir, video_id) {
        return Ok(cached);
    }

    if !is_yt_dlp_available() {
        return Err("yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned());
    }
    std::fs::create_dir_all(cache_dir)
        .map_err(|err| format!("Не удалось создать каталог кэша {}: {err}", cache_dir.display()))?;

    let template = cache_dir
        .join(format!("{video_id}.%(ext)s"))
        .to_string_lossy()
        .into_owned();
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    let args = [
        "--no-playlist",
        "--no-progress",
        "-f",
        "bestaudio[ext=m4a]/bestaudio",
        "-x",
        "--audio-format",
        "mp3",
        "--audio-quality",
        "0",
        "-o",
        template.as_str(),
        url.as_str(),
    ];
    run_yt_dlp_output(cookies, &args)
        .map_err(|err| format!("Не удалось скачать аудио YouTube: {err}"))?;

    find_cached_audio(cache_dir, video_id).ok_or_else(|| {
        format!("yt-dlp завершился успешно, но файл кэша для {video_id} не найден")
    })
}

/// Удаляет из кэша самые старые файлы, пока его размер не станет <= `max_bytes`.
pub fn enforce_cache_limit(cache_dir: &Path, max_bytes: u64) -> Result<(), String> {
    let entries = match std::fs::read_dir(cache_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("Не удалось прочитать кэш: {err}")),
    };

    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total_bytes = 0_u64;
    for entry in entries.filter_map(Result::ok) {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(metadata.len());
        files.push((modified, metadata.len(), entry.path()));
    }

    if total_bytes <= max_bytes {
        return Ok(());
    }

    files.sort_by_key(|(modified, _, _)| *modified);
    for (_, size, path) in files {
        if total_bytes <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(size);
        }
    }
    Ok(())
}

/// Полностью очищает каталог кэша YouTube от файлов.
pub fn clear_cache(cache_dir: &Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(cache_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("Не удалось прочитать кэш: {err}")),
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_file() {
            std::fs::remove_file(&path)
                .map_err(|err| format!("Не удалось удалить {}: {err}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_ids_from_links() {
        let id = "dQw4w9WgXcQ";
        assert_eq!(extract_video_id(id).as_deref(), Some(id));
        assert_eq!(
            extract_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDdQw4w9WgXcQ")
                .as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_video_id("https://youtu.be/dQw4w9WgXcQ?t=42").as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_video_id("https://music.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_video_id("https://www.youtube.com/shorts/dQw4w9WgXcQ").as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_video_id("https://www.youtube.com/embed/dQw4w9WgXcQ").as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_video_id("youtube.com/watch?v=dQw4w9WgXcQ").as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_video_id("https://example.com/watch?v=dQw4w9WgXcQ"),
            None
        );
        assert_eq!(extract_video_id("not an id"), None);
        assert_eq!(extract_video_id(""), None);
    }

    #[test]
    fn cookieless_args_no_cookies() {
        let c = YtDlpCookies::default();
        let args = build_yt_dlp_args(&c, &["--flat-playlist", "-J", "ytsearch1:test"]);
        assert!(!args.iter().any(|arg| arg == "--cookies"));
        assert!(!args.iter().any(|arg| arg == "--cookies-from-browser"));
        assert_eq!(args[0], "--no-warnings");
        assert_eq!(&args[1..], &["--flat-playlist", "-J", "ytsearch1:test"]);
    }

    #[test]
    fn cookie_browser_args_when_set() {
        let c = YtDlpCookies {
            cookies_browser: Some("chrome".to_owned()),
            ..Default::default()
        };
        let args = build_yt_dlp_args(&c, &[]);
        assert!(args.iter().any(|arg| arg == "--cookies-from-browser"));
        assert!(args.iter().any(|arg| arg == "chrome"));
    }

    #[test]
    fn fallback_extractor_args_built_only_when_requested() {
        let c = YtDlpCookies {
            cookies_browser: Some("firefox".to_owned()),
            ..Default::default()
        };
        let normal = build_yt_dlp_args_with_extractor(&c, &["-f", "bestaudio"], None);
        assert!(!normal.iter().any(|arg| arg == "--extractor-args"));
        assert!(normal.iter().any(|arg| arg == "--cookies-from-browser"));

        let fallback = build_yt_dlp_args_with_extractor(
            &c,
            &["-f", "bestaudio"],
            Some(PLAYER_CLIENT_FALLBACKS[0]),
        );
        assert!(fallback.iter().any(|arg| arg == "--extractor-args"));
        assert!(fallback
            .iter()
            .any(|arg| arg == "youtube:player_client=android,web_safari"));
        assert!(fallback.iter().any(|arg| arg == "--cookies-from-browser"));
        assert!(fallback.iter().any(|arg| arg == "firefox"));
    }

    #[test]
    fn cookie_description_lists_actual_sources() {
        let none = YtDlpCookies::default();
        assert!(cookie_source_description(&none).contains("ничего"));

        let browser = YtDlpCookies {
            cookies_browser: Some("chrome".to_owned()),
            ..Default::default()
        };
        assert!(cookie_source_description(&browser).contains("браузер chrome"));
    }

    #[test]
    fn parses_missing_entries_and_broken_items() {
        assert!(parse_tracks("{}").unwrap().is_empty());
        assert!(parse_tracks(r#"{"entries": null}"#).unwrap().is_empty());
        assert!(parse_tracks(r#"{"entries": "oops"}"#).unwrap().is_empty());

        let json = r#"{
            "entries": [
                {"id": "dQw4w9WgXcQ"},
                {"id": "9bZkp7q19f0", "title": "Song", "duration": null},
                {"id": "aaaaaaaaaaa", "title": "Timed", "duration": "123.4"},
                {"title": "Без ID"},
                null,
                "broken"
            ]
        }"#;
        let tracks = parse_tracks(json).unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].title, "Без названия");
        assert_eq!(tracks[0].duration_secs, 0);
        assert_eq!(tracks[1].title, "Song");
        assert_eq!(tracks[1].duration_secs, 0);
        assert_eq!(tracks[2].duration_secs, 123);
    }

    #[test]
    fn cache_hit_returns_existing_nonempty_file() {
        let dir = std::env::temp_dir().join(format!(
            "nmb-youtube-cache-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stale_webm = dir.join("dQw4w9WgXcQ.webm");
        std::fs::write(&stale_webm, b"old video").unwrap();
        let cached = dir.join("dQw4w9WgXcQ.mp3");
        std::fs::write(&cached, b"audio data").unwrap();

        let cookies = YtDlpCookies::default();
        let result = download_to_cache("dQw4w9WgXcQ", &dir, &cookies).unwrap();
        assert_eq!(result, cached);
        assert!(!stale_webm.exists());

        clear_cache(&dir).unwrap();
        assert!(!cached.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_limit_zero_clears_old_files() {
        let dir = std::env::temp_dir().join(format!(
            "nmb-youtube-limit-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mp3"), b"1234").unwrap();
        std::fs::write(dir.join("b.mp3"), b"5678").unwrap();

        enforce_cache_limit(&dir, 0).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_or_missing_cookie_settings_are_ignored() {
        let c = YtDlpCookies {
            cookies_browser: Some("   ".to_owned()),
            cookies_file: Some(PathBuf::from("/definitely/not/here/cookies.txt")),
            ..Default::default()
        };
        let args = build_yt_dlp_args(&c, &[]);
        assert!(!args.iter().any(|arg| arg == "--cookies"));
        assert!(!args.iter().any(|arg| arg == "--cookies-from-browser"));
    }
}

/// Для списков берём компактное превью YouTube `mqdefault.jpg` (320x180)
/// вместо оригинала; для крупной обложки сохраняем исходный URL.
pub fn cover_url_for_size(url: &str, full: bool) -> String {
    let url = url.trim();
    if url.is_empty() || full {
        return url.to_owned();
    }
    let (base, _) = url.split_once('?').unwrap_or((url, ""));
    let lower = base.to_ascii_lowercase();
    if !(lower.contains("ytimg.com") || lower.contains("youtube.com")) {
        return url.to_owned();
    }
    if !(lower.contains("/vi/") || lower.contains("/vi_webp/") || lower.contains("/an_/")) {
        return url.to_owned();
    }
    let Some(slash) = base.rfind('/') else {
        return url.to_owned();
    };
    format!("{}mqdefault.jpg", &base[..slash + 1])
}
