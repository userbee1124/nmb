// Модуль YouTube ещё интегрируется в UI; публичный API используется тестами и будущими экранами.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::models::{CommunityPlaylist, PlaylistSource, Track, TrackSource};

const RECOMMENDATION_CACHE_LIMIT: usize = 12;
const RECOMMENDATION_FETCH_LIMIT: usize = 75;
const DEFAULT_RECOMMENDATION_QUERY: &str = "music mix";
const COMMUNITY_PLAYLIST_ENRICH_THREADS: usize = 4;
const COMMUNITY_PLAYLIST_ENRICH_ENTRIES: &str = "4";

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
        if !path.as_os_str().is_empty() && !path_text.trim().is_empty() {
            if path.is_file() {
                sources.push(format!("файл cookies ({})", path.display()));
            } else {
                sources.push(format!("файл cookies не найден ({})", path.display()));
            }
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

fn has_configured_cookies(cookies: &YtDlpCookies) -> bool {
    let file_ok = cookies
        .cookies_file
        .as_ref()
        .map(|path| {
            let text = path.to_string_lossy();
            !path.as_os_str().is_empty() && !text.trim().is_empty() && path.is_file()
        })
        .unwrap_or(false);
    let browser_ok = cookies
        .cookies_browser
        .as_deref()
        .map(str::trim)
        .is_some_and(|browser| !browser.is_empty());
    file_ok || browser_ok
}

fn cookieless(cookies: &YtDlpCookies) -> YtDlpCookies {
    YtDlpCookies {
        cookies_browser: None,
        cookies_file: None,
        player_client_fallback: cookies.player_client_fallback,
    }
}

fn is_bot_check(stderr: &str) -> bool {
    stderr.contains("Sign in to confirm you're not a bot")
}

fn is_access_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    is_bot_check(stderr)
        || lower.contains("not a bot")
        || lower.contains("http error 403")
        || lower.contains("403: forbidden")
        || lower.contains("access denied")
        || lower.contains("login required")
        || lower.contains("sign in to confirm")
        || lower.contains("private video")
        || lower.contains("is private")
        || lower.contains("members-only")
        || lower.contains("age-restricted")
}

fn is_invalid_cookies_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    [
        "cookies are no longer valid",
        "invalid cookies",
        "cookies file",
        "cookie file",
        "does not look like a netscape format",
        "failed to decrypt",
        "could not decrypt",
        "unable to open cookie database",
        "failed to open cookies",
        "failed to load cookies",
        "no cookies found",
        "could not find cookies",
        "cookies for the authentication",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn format_expired_cookies_error(cookies: &YtDlpCookies) -> String {
    format!(
        "Cookies YouTube протухли или невалидны ({}). Обновите cookies.txt, переавторизуйтесь в браузере \
         или выберите другой режим cookies в Настройках. Также обновите yt-dlp (`yt-dlp -U`).",
        cookie_source_description(cookies)
    )
}

fn format_yt_dlp_failure(
    cookies: &YtDlpCookies,
    status: std::process::ExitStatus,
    stderr_all: &str,
    used_cookies: bool,
) -> String {
    let stderr = stderr_all.trim();
    let mut message = if is_invalid_cookies_error(stderr) {
        format_expired_cookies_error(cookies)
    } else if is_bot_check(stderr) || is_access_error(stderr) {
        let cookies_label = cookie_source_description(cookies);
        let attempt_note = if used_cookies {
            "Повтор с cookies также не помог"
        } else if has_configured_cookies(cookies) {
            "Повтор с cookies не выполнялся"
        } else {
            "Cookies не настроены"
        };
        format!(
            "yt-dlp: YouTube ограничил доступ (bot-check/403). {attempt_note}. Способ cookies: {cookies_label}. \
             Обновите yt-dlp командой `yt-dlp -U`, задайте cookies в Настройках (cookies.txt или браузер) \
             и используйте отдельный или инкогнито-аккаунт."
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

type ProgressCallback<'a> = &'a mut dyn FnMut(u64, Option<u64>);

fn spawn_yt_dlp_with_progress(
    full_args: &[String],
    on_progress: &mut Option<ProgressCallback<'_>>,
) -> Result<Output, String> {
    let mut child = Command::new("yt-dlp")
        .args(full_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned()
            } else {
                format!("Не удалось запустить yt-dlp: {err}")
            }
        })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stderr_thread = stderr.map(|stderr| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut reader = BufReader::new(stderr);
            let _ = reader.read_to_end(&mut buf);
            buf
        })
    });
    let mut stdout_buf = Vec::new();
    if let Some(stdout) = stdout {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            if let Some(callback) = on_progress.as_mut() {
                if let Some((downloaded, total)) =
                    crate::cache::parse_yt_dlp_progress_line(&line)
                {
                    (**callback)(downloaded, total);
                }
            }
            stdout_buf.extend_from_slice(line.as_bytes());
            stdout_buf.push(b'\n');
        }
    }
    let status = child
        .wait()
        .map_err(|err| format!("Не удалось дождаться yt-dlp: {err}"))?;
    let stderr = stderr_thread
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    Ok(Output {
        status,
        stdout: stdout_buf,
        stderr,
    })
}

fn run_single_yt_dlp(
    cookies: &YtDlpCookies,
    args: &[&str],
    on_progress: &mut Option<ProgressCallback<'_>>,
) -> Result<Output, String> {
    let full_args = build_yt_dlp_args(cookies, args);
    eprintln!("[yt-dlp] команда: yt-dlp {}", full_args.join(" "));
    if on_progress.is_some() {
        spawn_yt_dlp_with_progress(&full_args, on_progress)
    } else {
        Command::new("yt-dlp")
            .args(&full_args)
            .output()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    "yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned()
                } else {
                    format!("Не удалось запустить yt-dlp: {err}")
                }
            })
    }
}

/// Запускает `yt-dlp`: сначала без cookies; при bot-check/403 и настроенных
/// cookies делает ровно один повтор с ними.
fn run_yt_dlp_output(cookies: &YtDlpCookies, args: &[&str]) -> Result<Output, String> {
    run_yt_dlp_output_progress(cookies, args, None)
}

fn run_yt_dlp_output_progress(
    cookies: &YtDlpCookies,
    args: &[&str],
    mut on_progress: Option<ProgressCallback<'_>>,
) -> Result<Output, String> {
    if !is_yt_dlp_available() {
        return Err("yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned());
    }

    let first = run_single_yt_dlp(&cookieless(cookies), args, &mut on_progress)?;
    if first.status.success() {
        return Ok(first);
    }
    let first_stderr = String::from_utf8_lossy(&first.stderr).into_owned();
    eprintln!(
        "[yt-dlp] ошибка выхода ({}, code={:?}); stderr:\n{}",
        first.status,
        first.status.code(),
        first_stderr
    );

    if is_access_error(first_stderr.trim()) && has_configured_cookies(cookies) {
        eprintln!(
            "[yt-dlp] доступ ограничен без cookies, повторяю 1 раз с cookies: {}",
            cookie_source_description(cookies)
        );
        let second = run_single_yt_dlp(cookies, args, &mut on_progress)?;
        if second.status.success() {
            return Ok(second);
        }
        let second_stderr = String::from_utf8_lossy(&second.stderr).into_owned();
        eprintln!(
            "[yt-dlp] ошибка выхода с cookies ({}, code={:?}); stderr:\n{}",
            second.status,
            second.status.code(),
            second_stderr
        );
        return Err(format_yt_dlp_failure(
            cookies,
            second.status,
            &second_stderr,
            true,
        ));
    }

    Err(format_yt_dlp_failure(
        cookies,
        first.status,
        &first_stderr,
        false,
    ))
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
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_invalid_cookies_error(&stderr) {
            return Err(format_expired_cookies_error(cookies));
        }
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
        album: String::new(),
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
    let limit = limit.clamp(1, 75);
    let target = format!("ytsearch{limit}:{query}");
    let json = run_yt_dlp(cookies, &["--flat-playlist", "-J", &target])
        .map_err(|err| format!("Ошибка поиска YouTube (ytsearch): {err}"))?;
    let mut tracks =
        parse_tracks(&json).map_err(|err| format!("Ошибка поиска YouTube (ytsearch): {err}"))?;
    tracks.truncate(limit);
    if tracks.is_empty() {
        return Err(
            "YouTube не вернул результатов. Проверьте подключение, обновите yt-dlp (`yt-dlp -U`) \
             или проверьте cookies в Настройках (возможно, они устарели)."
                .to_owned(),
        );
    }
    Ok(tracks)
}

fn value_u64(value: &serde_json::Value, key: &str) -> Option<u64> {
    let raw = value.get(key)?;
    if let Some(number) = raw.as_u64() {
        return Some(number);
    }
    if let Some(number) = raw.as_i64() {
        return (number >= 0).then_some(number as u64);
    }
    if let Some(number) = raw.as_f64() {
        return (number.is_finite() && number >= 0.0).then_some(number.round() as u64);
    }
    raw.as_str()?.trim().parse::<u64>().ok()
}

fn encode_query_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn push_unique_cover(covers: &mut Vec<String>, url: Option<String>) {
    if covers.len() >= 4 {
        return;
    }
    let Some(url) = url else {
        return;
    };
    let url = url.trim();
    if url.is_empty() || covers.iter().any(|existing| existing == url) {
        return;
    }
    covers.push(url.to_owned());
}

fn parse_community_playlists_search(
    json: &str,
    limit: usize,
) -> Result<Vec<CommunityPlaylist>, String> {
    let response: serde_json::Value = serde_json::from_str(json)
        .map_err(|err| format!("Не удалось разобрать ответ yt-dlp: {err}"))?;
    let Some(entries) = response.get("entries").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut playlists = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if !entry.is_object() {
            continue;
        }
        let raw_url = value_string(entry, "url")
            .or_else(|| value_string(entry, "webpage_url"))
            .unwrap_or_default();
        if !(raw_url.contains("list=") || raw_url.contains("/playlist")) {
            continue;
        }
        let Some(id) = value_string(entry, "id") else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url
        } else {
            format!("https://www.youtube.com/playlist?list={id}")
        };
        let title =
            value_string(entry, "title").unwrap_or_else(|| "Playlist".to_owned());
        let author = value_string(entry, "uploader")
            .or_else(|| value_string(entry, "channel"))
            .unwrap_or_else(|| "YouTube".to_owned());
        let mut cover_urls = Vec::new();
        push_unique_cover(&mut cover_urls, extract_thumbnail(entry));
        playlists.push(CommunityPlaylist {
            id,
            title,
            author,
            source: PlaylistSource::YouTube,
            url,
            track_count: value_u64(entry, "playlist_count")
                .or_else(|| value_u64(entry, "track_count")),
            views: value_u64(entry, "view_count"),
            cover_urls,
        });
        if playlists.len() >= limit {
            break;
        }
    }
    Ok(playlists)
}

fn apply_playlist_detail(playlist: &mut CommunityPlaylist, json: &str) {
    let Ok(detail) = serde_json::from_str::<serde_json::Value>(json) else {
        return;
    };
    if let Some(title) = value_string(&detail, "title") {
        playlist.title = title;
    }
    if let Some(author) = value_string(&detail, "uploader")
        .or_else(|| value_string(&detail, "channel"))
    {
        playlist.author = author;
    }
    if let Some(url) = value_string(&detail, "webpage_url") {
        playlist.url = url;
    }
    if let Some(count) = value_u64(&detail, "playlist_count")
        .or_else(|| value_u64(&detail, "track_count"))
    {
        playlist.track_count = Some(count);
    }
    if let Some(views) = value_u64(&detail, "view_count") {
        playlist.views = Some(views);
    }
    let mut covers = Vec::new();
    if let Some(entries) = detail.get("entries").and_then(serde_json::Value::as_array) {
        for entry in entries {
            push_unique_cover(&mut covers, extract_thumbnail(entry));
            if covers.len() >= 4 {
                break;
            }
        }
    }
    if covers.is_empty() {
        push_unique_cover(&mut covers, extract_thumbnail(&detail));
    }
    if !covers.is_empty() {
        playlist.cover_urls = covers;
    }
}

fn enrich_community_playlist(
    mut playlist: CommunityPlaylist,
    cookies: &YtDlpCookies,
) -> CommunityPlaylist {
    let url = playlist.url.clone();
    if let Ok(json) = run_yt_dlp(
        cookies,
        &[
            "--flat-playlist",
            "--playlist-end",
            COMMUNITY_PLAYLIST_ENRICH_ENTRIES,
            "-J",
            &url,
        ],
    ) {
        apply_playlist_detail(&mut playlist, &json);
    }
    playlist
}

fn enrich_community_playlists(playlists: &mut [CommunityPlaylist], cookies: &YtDlpCookies) {
    if playlists.is_empty() {
        return;
    }
    let snapshot = playlists.to_vec();
    let worker_count = snapshot
        .len()
        .min(COMMUNITY_PLAYLIST_ENRICH_THREADS)
        .max(1);
    let mut updates = Vec::with_capacity(snapshot.len());
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let snapshot_ref = &snapshot;
        for worker in 0..worker_count {
            let tx = tx.clone();
            let cookies = cookies.clone();
            scope.spawn(move || {
                let mut index = worker;
                while let Some(item) = snapshot_ref.get(index) {
                    let enriched = enrich_community_playlist(item.clone(), &cookies);
                    let _ = tx.send((index, enriched));
                    index += worker_count;
                }
            });
        }
        drop(tx);
        while let Ok(update) = rx.recv() {
            updates.push(update);
        }
    });
    for (index, playlist) in updates {
        if let Some(slot) = playlists.get_mut(index) {
            *slot = playlist;
        }
    }
}

fn merge_community_playlists(
    lists: Vec<Vec<CommunityPlaylist>>,
    limit: usize,
) -> Vec<CommunityPlaylist> {
    let mut result = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_urls = HashSet::new();
    let max_len = lists.iter().map(Vec::len).max().unwrap_or(0);
    'outer: for index in 0..max_len {
        for list in &lists {
            let Some(playlist) = list.get(index) else {
                continue;
            };
            let id_key = playlist.id.to_lowercase();
            let url_key = playlist.url.to_lowercase();
            if (!id_key.is_empty() && seen_ids.contains(&id_key))
                || (!url_key.is_empty() && seen_urls.contains(&url_key))
            {
                continue;
            }
            if !id_key.is_empty() {
                seen_ids.insert(id_key);
            }
            if !url_key.is_empty() {
                seen_urls.insert(url_key);
            }
            result.push(playlist.clone());
            if result.len() >= limit {
                break 'outer;
            }
        }
    }
    result
}

/// Ищет публичные плейлисты YouTube одним запросом через `--flat-playlist`
/// (без обогащения и скачивания треков).
pub fn search_playlists(
    query: &str,
    limit: usize,
    cookies: &YtDlpCookies,
) -> Result<Vec<CommunityPlaylist>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Пустой поисковый запрос".to_owned());
    }
    let limit = limit.clamp(1, 50);
    let search_url = format!(
        "https://www.youtube.com/results?search_query={}&sp=EgIQAw%253D%253D",
        encode_query_component(query)
    );
    let json = run_yt_dlp(cookies, &["--flat-playlist", "-J", &search_url])
        .map_err(|err| format!("Ошибка поиска плейлистов YouTube: {err}"))?;
    parse_community_playlists_search(&json, limit)
        .map_err(|err| format!("Ошибка разбора плейлистов YouTube: {err}"))
}

/// Ищет публичные плейлисты YouTube по списку персональных запросов.
pub fn community_playlists(
    queries: &[String],
    limit: usize,
    cookies: &YtDlpCookies,
) -> Result<Vec<CommunityPlaylist>, String> {
    let queries: Vec<&str> = queries
        .iter()
        .map(|query| query.trim())
        .filter(|query| !query.is_empty())
        .take(5)
        .collect();
    if queries.is_empty() {
        return Err("Пустой поисковый запрос".to_owned());
    }
    let limit = limit.clamp(1, 16);
    let per_query_limit = (limit * 2).clamp(1, 16);
    let mut lists = Vec::new();
    let mut last_error = None;
    for query in queries {
        let search_url = format!(
            "https://www.youtube.com/results?search_query={}&sp=EgIQAw%253D%253D",
            encode_query_component(query)
        );
        match run_yt_dlp(cookies, &["--flat-playlist", "-J", &search_url]) {
            Ok(json) => match parse_community_playlists_search(&json, per_query_limit) {
                Ok(list) => {
                    if !list.is_empty() {
                        lists.push(list);
                    }
                }
                Err(err) => {
                    last_error = Some(format!("Ошибка разбора плейлистов YouTube: {err}"));
                }
            },
            Err(err) => {
                last_error = Some(format!("Ошибка поиска плейлистов YouTube: {err}"));
            }
        }
    }
    if lists.is_empty() {
        return Err(last_error
            .unwrap_or_else(|| "Плейлисты YouTube не найдены".to_owned()));
    }
    let mut playlists = merge_community_playlists(lists, limit);
    if playlists.is_empty() {
        return Ok(playlists);
    }
    enrich_community_playlists(&mut playlists, cookies);
    Ok(playlists)
}

/// Лениво загружает список треков внешнего плейлиста через `--flat-playlist`.
pub fn fetch_playlist_tracks(
    url: &str,
    limit: usize,
    cookies: &YtDlpCookies,
) -> Result<Vec<Track>, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Не указана ссылка на плейлист".to_owned());
    }
    let limit = limit.clamp(1, 100);
    let end = limit.to_string();
    let json = run_yt_dlp(
        cookies,
        &["--flat-playlist", "--playlist-end", end.as_str(), "-J", url],
    )
    .map_err(|err| format!("Не удалось загрузить плейлист YouTube: {err}"))?;
    let mut tracks = parse_tracks(&json)
        .map_err(|err| format!("Не удалось разобрать плейлист YouTube: {err}"))?;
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
    let limit = limit.clamp(1, 75);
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

struct RecommendationCache {
    entries: HashMap<String, Vec<Track>>,
    order: VecDeque<String>,
}

fn recommendation_cache() -> &'static Mutex<RecommendationCache> {
    static CACHE: OnceLock<Mutex<RecommendationCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(RecommendationCache {
            entries: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

fn recommendation_cache_get(key: &str) -> Option<Vec<Track>> {
    let cache = recommendation_cache().lock().ok()?;
    cache.entries.get(key).cloned()
}

fn recommendation_cache_put(key: String, tracks: Vec<Track>) {
    let Ok(mut cache) = recommendation_cache().lock() else {
        return;
    };
    if !cache.entries.contains_key(&key) {
        cache.order.push_back(key.clone());
    }
    cache.entries.insert(key, tracks);
    while cache.entries.len() > RECOMMENDATION_CACHE_LIMIT {
        let Some(old) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&old);
    }
}

fn clear_recommendation_cache() {
    if let Ok(mut cache) = recommendation_cache().lock() {
        cache.entries.clear();
        cache.order.clear();
    }
}

fn filter_recommendation_candidates(
    candidates: Vec<Track>,
    exclude_keys: &HashSet<String>,
    limit: usize,
) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for track in candidates {
        let key = crate::soundcloud::track_dedup_key(&track);
        if exclude_keys.contains(&key) || !seen.insert(key) {
            continue;
        }
        result.push(track);
        if result.len() >= limit {
            break;
        }
    }
    result
}

/// Рекомендации YouTube: микс по недавнему видео или поиск по артистам/дефолту.
pub fn recommendations(
    video_id: Option<&str>,
    seeds: &[String],
    exclude_keys: &HashSet<String>,
    cookies: &YtDlpCookies,
    limit: usize,
    force_refresh: bool,
) -> Result<Vec<Track>, String> {
    let video_id = video_id.map(str::trim).filter(|id| !id.is_empty());
    let mut queries = Vec::new();
    if video_id.is_none() {
        let mut seen = HashSet::new();
        for seed in seeds {
            let seed = seed.trim();
            if seed.is_empty() {
                continue;
            }
            let key = seed.to_lowercase();
            if seen.insert(key) {
                queries.push(seed.to_owned());
            }
            if queries.len() >= 2 {
                break;
            }
        }
        if queries.is_empty() {
            queries.push(DEFAULT_RECOMMENDATION_QUERY.to_owned());
        }
    }

    let cache_key = match video_id {
        Some(id) => format!("mix:{id}"),
        None => format!(
            "seeds:{}",
            queries
                .iter()
                .map(|query| query.to_lowercase())
                .collect::<Vec<_>>()
                .join("|")
        ),
    };

    let mut candidates = if force_refresh {
        None
    } else {
        recommendation_cache_get(&cache_key)
    };
    if candidates.is_none() {
        let mut fetched = if let Some(id) = video_id {
            fetch_related(id, RECOMMENDATION_FETCH_LIMIT, cookies)?
        } else {
            let mut collected = Vec::new();
            let mut any_ok = false;
            let mut last_error = None;
            for query in &queries {
                match search_tracks(query.clone(), RECOMMENDATION_FETCH_LIMIT, cookies) {
                    Ok(tracks) => {
                        any_ok = true;
                        collected.extend(tracks);
                    }
                    Err(err) => last_error = Some(err),
                }
            }
            if !any_ok && collected.is_empty() {
                return Err(last_error.unwrap_or_else(|| {
                    "Не удалось загрузить рекомендации YouTube".to_owned()
                }));
            }
            collected
        };
        let mut seen = HashSet::new();
        fetched.retain(|track| {
            seen.insert(crate::soundcloud::track_dedup_key(track))
        });
        fetched.truncate(RECOMMENDATION_FETCH_LIMIT);
        recommendation_cache_put(cache_key, fetched.clone());
        candidates = Some(fetched);
    }

    Ok(filter_recommendation_candidates(
        candidates.unwrap_or_default(),
        exclude_keys,
        limit.clamp(1, 75),
    ))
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
    download_to_cache_with_progress(video_id, cache_dir, cookies, "", || {})
}

/// Скачивает аудио в кэш, транслируя прогресс в общий реестр и вызывая `on_update`.
pub fn download_to_cache_with_progress(
    video_id: &str,
    cache_dir: &Path,
    cookies: &YtDlpCookies,
    title: &str,
    mut on_update: impl FnMut(),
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
    let progress_id = format!("yt:{video_id}");
    let args = [
        "--no-playlist",
        "--newline",
        "--progress-template",
        crate::cache::YT_DLP_PROGRESS_TEMPLATE,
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
    crate::cache::begin_cache_progress(&progress_id, title);
    on_update();
    let mut on_progress = |downloaded: u64, total: Option<u64>| {
        crate::cache::report_cache_progress(&progress_id, downloaded, total);
        on_update();
    };
    let result = run_yt_dlp_output_progress(cookies, &args, Some(&mut on_progress));
    crate::cache::finish_cache_progress(&progress_id);
    result.map_err(|err| format!("Не удалось скачать аудио YouTube: {err}"))?;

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

    #[test]
    fn access_errors_and_expired_cookies_are_detected() {
        assert!(is_access_error("ERROR: Sign in to confirm you're not a bot"));
        assert!(is_access_error("ERROR: HTTP Error 403: Forbidden"));
        assert!(is_access_error("This video is private"));
        assert!(!is_access_error("ERROR: Video unavailable in your country maybe?")); // control unrelated phrase
        assert!(is_invalid_cookies_error(
            "ERROR: cookies are no longer valid (expired)"
        ));
        assert!(is_invalid_cookies_error(
            "ERROR: does not look like a Netscape format cookies file"
        ));
        assert!(!is_invalid_cookies_error("ERROR: Video unavailable"));
    }

    #[test]
    fn cookie_fallback_config_is_detected_safely() {
        let none = YtDlpCookies::default();
        assert!(!has_configured_cookies(&none));

        let browser = YtDlpCookies {
            cookies_browser: Some(" firefox ".to_owned()),
            ..Default::default()
        };
        assert!(has_configured_cookies(&browser));

        let missing = YtDlpCookies {
            cookies_file: Some(PathBuf::from("/definitely/not/here/cookies.txt")),
            ..Default::default()
        };
        assert!(!has_configured_cookies(&missing));

        let dir = std::env::temp_dir().join(format!(
            "nmb-youtube-cookies-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cookies.txt");
        std::fs::write(&file, b"# Netscape HTTP Cookie File\n").unwrap();
        let file_cookies = YtDlpCookies {
            cookies_file: Some(file.clone()),
            ..Default::default()
        };
        assert!(has_configured_cookies(&file_cookies));
        let args = build_yt_dlp_args(&file_cookies, &[]);
        let file_text = file.to_string_lossy().into_owned();
        assert!(args.iter().any(|arg| arg == "--cookies"));
        assert!(args.iter().any(|arg| arg == &file_text));
        assert!(format_expired_cookies_error(&file_cookies).contains("протухли"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rec_track(id: &str, artist: &str, title: &str) -> Track {
        Track {
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: String::new(),
            duration_secs: 60,
            source: TrackSource::YouTube(id.to_owned()),
            cover_art: None,
            cover_url: None,
        }
    }

    #[test]
    fn youtube_recommendations_filter_dedup_and_exclude() {
        let candidates = vec![
            rec_track("aaaaaaaaaaa", "Artist", "Song"),
            rec_track("bbbbbbbbbbb", " artist ", "song"),
            rec_track("ccccccccccc", "Other", "Keep"),
            rec_track("ddddddddddd", "Excluded", "Nope"),
        ];
        let mut exclude = HashSet::new();
        exclude.insert(crate::soundcloud::track_dedup_key(&rec_track(
            "eeeeeeeeeee",
            "Excluded",
            "Nope",
        )));
        let filtered = filter_recommendation_candidates(candidates, &exclude, 10);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].title, "Song");
        assert_eq!(filtered[1].title, "Keep");
    }

    #[test]
    fn parses_community_playlist_search_and_detail() {
        let search_json = r#"{
            "entries": [
                {
                    "id": "PL123",
                    "title": "Mix",
                    "uploader": "Author",
                    "url": "https://www.youtube.com/playlist?list=PL123",
                    "view_count": 42,
                    "thumbnails": [{"url": "https://i.ytimg.com/vi/a/hqdefault.jpg"}]
                },
                {"id": "vid", "title": "Not a playlist", "url": "https://youtu.be/x"}
            ]
        }"#;
        let mut playlists = parse_community_playlists_search(search_json, 12).unwrap();
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].id, "PL123");
        assert_eq!(playlists[0].source, PlaylistSource::YouTube);
        assert_eq!(playlists[0].views, Some(42));
        assert_eq!(playlists[0].cover_urls.len(), 1);

        let detail_json = r#"{
            "title": "Mix Detail",
            "uploader": "Author 2",
            "playlist_count": 12,
            "view_count": 99,
            "entries": [
                {"thumbnails": [{"url": "https://i.ytimg.com/vi/a/hq.jpg"}]},
                {"thumbnails": [{"url": "https://i.ytimg.com/vi/b/hq.jpg"}]},
                {"thumbnails": [{"url": "https://i.ytimg.com/vi/c/hq.jpg"}]},
                {"thumbnails": [{"url": "https://i.ytimg.com/vi/d/hq.jpg"}]}
            ]
        }"#;
        apply_playlist_detail(&mut playlists[0], detail_json);
        assert_eq!(playlists[0].title, "Mix Detail");
        assert_eq!(playlists[0].author, "Author 2");
        assert_eq!(playlists[0].track_count, Some(12));
        assert_eq!(playlists[0].views, Some(99));
        assert_eq!(playlists[0].cover_urls.len(), 4);
    }

    #[test]
    fn youtube_recommendation_cache_is_bounded() {
        clear_recommendation_cache();
        for index in 0..(RECOMMENDATION_CACHE_LIMIT + 5) {
            recommendation_cache_put(format!("k{index}"), Vec::new());
        }
        let cache = recommendation_cache().lock().unwrap();
        assert_eq!(cache.entries.len(), RECOMMENDATION_CACHE_LIMIT);
        assert!(!cache.entries.contains_key("k0"));
        assert!(cache.entries.contains_key("k12"));
        drop(cache);
        clear_recommendation_cache();
    }
}

/// Кандидаты URL обложки YouTube: для крупной карточки сначала maxresdefault,
/// затем sddefault/hqdefault/mqdefault; для списков — компактное превью.
pub fn cover_url_candidates(url: &str, full: bool) -> Vec<String> {
    let url = url.trim();
    if url.is_empty() {
        return Vec::new();
    }
    let (base, _) = url.split_once('?').unwrap_or((url, ""));
    let lower = base.to_ascii_lowercase();
    if !(lower.contains("ytimg.com") || lower.contains("youtube.com")) {
        return vec![url.to_owned()];
    }
    if !(lower.contains("/vi/") || lower.contains("/vi_webp/") || lower.contains("/an_/")) {
        return vec![url.to_owned()];
    }
    let Some(slash) = base.rfind('/') else {
        return vec![url.to_owned()];
    };
    let prefix = &base[..slash + 1];
    let names: &[&str] = if full {
        &[
            "maxresdefault.jpg",
            "sddefault.jpg",
            "hqdefault.jpg",
            "mqdefault.jpg",
        ]
    } else {
        &["mqdefault.jpg", "hqdefault.jpg", "default.jpg"]
    };
    let mut candidates: Vec<String> = names
        .iter()
        .map(|name| format!("{prefix}{name}"))
        .collect();
    if !candidates.iter().any(|candidate| candidate == url) {
        candidates.push(url.to_owned());
    }
    candidates
}

/// Для списков берём компактное превью YouTube `mqdefault.jpg` (320x180),
/// для крупной обложки — лучший доступный хайрез-вариант.
pub fn cover_url_for_size(url: &str, full: bool) -> String {
    cover_url_candidates(url, full)
        .into_iter()
        .next()
        .unwrap_or_else(|| url.trim().to_owned())
}
