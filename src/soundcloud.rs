#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use crate::models::{CommunityPlaylist, PlaylistSource, Track, TrackSource};

const SOUNDCLOUD_CLIENT_ID_HTML_URL: &str = "https://soundcloud.com/";
const SOUNDCLOUD_PLAYLIST_SEARCH_URL: &str =
    "https://api-v2.soundcloud.com/search/playlists";

/// Максимум записей в кэше рекомендаций.
const RECOMMENDATION_CACHE_LIMIT: usize = 12;
/// Сколько кандидатов тянем с SoundCloud для рекомендаций.
const RECOMMENDATION_FETCH_LIMIT: usize = 75;
/// Дефолтный запрос, если истории/сидов ещё нет.
const DEFAULT_RECOMMENDATION_QUERY: &str = "electronic";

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

fn run_yt_dlp_with_progress(
    args: &[&str],
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<String, String> {
    if !is_yt_dlp_available() {
        return Err("yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.".to_owned());
    }

    eprintln!("[soundcloud][yt-dlp] команда: yt-dlp {}", args.join(" "));
    let mut child = Command::new("yt-dlp")
        .args(args)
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
            if let Some((downloaded, total)) = crate::cache::parse_yt_dlp_progress_line(&line) {
                on_progress(downloaded, total);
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

    if !status.success() {
        let stderr_all = String::from_utf8_lossy(&stderr).into_owned();
        eprintln!(
            "[soundcloud][yt-dlp] ошибка выхода ({}, code={:?}); stderr:\n{}",
            status,
            status.code(),
            stderr_all
        );
        let stderr = stderr_all.trim();
        return Err(if stderr.is_empty() {
            format!("yt-dlp завершился с ошибкой ({status})")
        } else {
            format!("yt-dlp завершился с ошибкой ({status}):\n{stderr}")
        });
    }

    Ok(String::from_utf8_lossy(&stdout_buf).trim().to_owned())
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

fn slug_to_title(slug: &str) -> String {
    slug.replace(['-', '_'], " ").trim().to_owned()
}

fn soundcloud_url_parts(url: &str) -> (Option<String>, Option<String>) {
    let without_scheme = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))
        .unwrap_or(url.trim());
    let (_, rest) = without_scheme.split_once('/').unwrap_or(("", ""));
    let segments: Vec<&str> = rest
        .split(['?', '#'])
        .next()
        .unwrap_or(rest)
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let author = segments
        .first()
        .map(|part| slug_to_title(part))
        .filter(|text| !text.is_empty());
    let title = segments
        .last()
        .map(|part| slug_to_title(part))
        .filter(|text| !text.is_empty());
    (author, title)
}

fn entry_to_track(entry: &serde_json::Value) -> Option<Track> {
    if !entry.is_object() {
        return None;
    }
    let id = value_stringish(entry, "id")?;
    let url = value_stringish(entry, "webpage_url")
        .or_else(|| value_stringish(entry, "url"))
        .unwrap_or_default();
    let (url_author, url_title) = soundcloud_url_parts(&url);
    let title = value_stringish(entry, "title")
        .or(url_title)
        .unwrap_or_else(|| "Без названия".to_owned());
    let artist = value_stringish(entry, "artist")
        .or_else(|| value_stringish(entry, "uploader"))
        .or(url_author)
        .unwrap_or_else(|| "SoundCloud".to_owned());
    let duration_secs = value_duration(entry)
        .map(|duration| duration.round() as u32)
        .unwrap_or(0);

    Some(Track {
        title,
        artist,
        album: String::new(),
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
    let limit = limit.clamp(1, 75);
    let target = format!("scsearch{limit}:{query}");
    let json = run_yt_dlp(&["--flat-playlist", "--no-warnings", "-J", &target])
        .map_err(|err| format!("Ошибка поиска SoundCloud (scsearch): {err}"))?;
    let mut tracks =
        parse_tracks(&json).map_err(|err| format!("Ошибка поиска SoundCloud (scsearch): {err}"))?;
    tracks.truncate(limit);
    Ok(tracks)
}

fn http_get_text(url: &str) -> Result<String, String> {
    if let Ok(output) = Command::new("curl")
        .args(["-fsSL", "--max-time", "15", "-A", "Mozilla/5.0", url])
        .output()
    {
        if output.status.success() && !output.stdout.is_empty() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    if let Ok(output) = Command::new("wget")
        .args([
            "-q",
            "-O",
            "-",
            "--timeout=15",
            "--user-agent=Mozilla/5.0",
            url,
        ])
        .output()
    {
        if output.status.success() && !output.stdout.is_empty() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    Err(format!("Не удалось получить ответ SoundCloud: {url}"))
}

fn extract_client_id(html: &str) -> Option<String> {
    let marker = "window.__sc_hydration";
    let start = html.find(marker)?;
    let rest = &html[start..];
    let eq = rest.find('=')?;
    let json_start = rest[eq + 1..].trim_start();
    let end = json_start.find("];")?;
    let value: serde_json::Value = serde_json::from_str(&json_start[..=end]).ok()?;
    for item in value.as_array()? {
        if item.get("hydratable").and_then(serde_json::Value::as_str) != Some("apiClient") {
            continue;
        }
        return item
            .get("data")?
            .get("id")?
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
    }
    None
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

fn value_u64ish(value: &serde_json::Value, key: &str) -> Option<u64> {
    let raw = value.get(key)?;
    if let Some(number) = raw.as_u64() {
        return Some(number);
    }
    if let Some(number) = raw.as_i64() {
        return (number >= 0).then_some(number as u64);
    }
    raw.as_str()?.trim().parse::<u64>().ok()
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

fn parse_community_playlists(
    json: &str,
    limit: usize,
) -> Result<Vec<CommunityPlaylist>, String> {
    let response: serde_json::Value = serde_json::from_str(json)
        .map_err(|err| format!("Не удалось разобрать ответ SoundCloud: {err}"))?;
    let Some(entries) = response.get("collection").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut playlists = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if !entry.is_object() {
            continue;
        }
        let Some(id) = value_stringish(entry, "id") else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(url) = value_stringish(entry, "permalink_url") else {
            continue;
        };
        let title =
            value_stringish(entry, "title").unwrap_or_else(|| "Playlist".to_owned());
        let author = entry
            .get("user")
            .and_then(|user| {
                value_stringish(user, "username")
                    .or_else(|| value_stringish(user, "full_name"))
            })
            .unwrap_or_else(|| "SoundCloud".to_owned());
        let mut cover_urls = Vec::new();
        push_unique_cover(
            &mut cover_urls,
            value_stringish(entry, "artwork_url"),
        );
        if let Some(tracks) = entry.get("tracks").and_then(serde_json::Value::as_array) {
            for track in tracks {
                if cover_urls.len() >= 4 {
                    break;
                }
                push_unique_cover(
                    &mut cover_urls,
                    value_stringish(track, "artwork_url"),
                );
            }
        }
        playlists.push(CommunityPlaylist {
            id,
            title,
            author,
            source: PlaylistSource::SoundCloud,
            url,
            track_count: value_u64ish(entry, "track_count"),
            views: value_u64ish(entry, "playback_count"),
            cover_urls,
        });
        if playlists.len() >= limit {
            break;
        }
    }
    Ok(playlists)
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

/// Ищет публичные плейлисты SoundCloud по списку персональных запросов.
pub fn community_playlists(
    queries: &[String],
    limit: usize,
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
    let html = http_get_text(SOUNDCLOUD_CLIENT_ID_HTML_URL)
        .map_err(|err| format!("Ошибка SoundCloud: {err}"))?;
    let client_id = extract_client_id(&html)
        .ok_or_else(|| "SoundCloud: не удалось получить client_id".to_owned())?;
    let mut lists = Vec::new();
    let mut last_error = None;
    let mut any_ok = false;
    for query in queries {
        let url = format!(
            "{SOUNDCLOUD_PLAYLIST_SEARCH_URL}?q={}&limit={limit}&client_id={}",
            encode_query_component(query),
            encode_query_component(&client_id)
        );
        match http_get_text(&url) {
            Ok(json) => match parse_community_playlists(&json, limit) {
                Ok(list) => {
                    any_ok = true;
                    if !list.is_empty() {
                        lists.push(list);
                    }
                }
                Err(err) => {
                    last_error = Some(format!("Ошибка разбора плейлистов SoundCloud: {err}"));
                }
            },
            Err(err) => {
                last_error = Some(format!("Ошибка поиска плейлистов SoundCloud: {err}"));
            }
        }
    }
    if !any_ok && lists.is_empty() {
        return Err(last_error
            .unwrap_or_else(|| "Плейлисты SoundCloud не найдены".to_owned()));
    }
    Ok(merge_community_playlists(lists, limit))
}

/// Лениво загружает список треков внешнего плейлиста SoundCloud.
pub fn fetch_playlist_tracks(url: &str, limit: usize) -> Result<Vec<Track>, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Не указана ссылка на плейлист".to_owned());
    }
    let limit = limit.clamp(1, 100);
    let end = limit.to_string();
    let json = run_yt_dlp(&[
        "--flat-playlist",
        "--no-warnings",
        "--playlist-end",
        end.as_str(),
        "-J",
        url,
    ])
    .map_err(|err| format!("Не удалось загрузить плейлист SoundCloud: {err}"))?;
    let mut tracks = parse_tracks(&json)
        .map_err(|err| format!("Не удалось разобрать плейлист SoundCloud: {err}"))?;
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
    download_to_cache_with_progress(id, url, cache_dir, "", || {})
}

/// Скачивает аудио SoundCloud, транслируя прогресс в общий реестр и вызывая `on_update`.
pub fn download_to_cache_with_progress(
    id: &str,
    url: &str,
    cache_dir: &Path,
    title: &str,
    mut on_update: impl FnMut(),
) -> Result<PathBuf, String> {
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
    let progress_id = format!("sc:{id}");
    let args = [
        "--no-playlist",
        "--newline",
        "--progress-template",
        crate::cache::YT_DLP_PROGRESS_TEMPLATE,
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
    crate::cache::begin_cache_progress(&progress_id, title);
    on_update();
    let mut on_progress = |downloaded: u64, total: Option<u64>| {
        crate::cache::report_cache_progress(&progress_id, downloaded, total);
        on_update();
    };
    let result = run_yt_dlp_with_progress(&args, &mut on_progress);
    crate::cache::finish_cache_progress(&progress_id);
    result.map_err(|err| format!("Не удалось скачать аудио SoundCloud: {err}"))?;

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

fn normalize_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Нормализованный ключ `artist + title` для дедупликации рекомендаций.
pub fn track_dedup_key(track: &Track) -> String {
    format!(
        "{}|{}",
        normalize_text(&track.artist),
        normalize_text(&track.title)
    )
}

fn recommendation_queries(seeds: &[String]) -> Vec<String> {
    let mut queries = Vec::new();
    let mut seen = HashSet::new();
    for seed in seeds {
        let seed = seed.trim();
        if seed.is_empty() {
            continue;
        }
        if seen.insert(normalize_text(seed)) {
            queries.push(seed.to_owned());
        }
        if queries.len() >= 3 {
            break;
        }
    }
    if queries.is_empty() {
        queries.push(DEFAULT_RECOMMENDATION_QUERY.to_owned());
    }
    queries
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

fn recommendation_cache_key(queries: &[String]) -> String {
    queries
        .iter()
        .map(|query| normalize_text(query))
        .collect::<Vec<_>>()
        .join("|")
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

/// Сбрасывает кэш рекомендаций (используется при Refresh).
pub fn clear_recommendation_cache() {
    if let Ok(mut cache) = recommendation_cache().lock() {
        cache.entries.clear();
        cache.order.clear();
    }
}

fn fetch_recommendation_candidates(
    queries: &[String],
    force_refresh: bool,
) -> Result<Vec<Track>, String> {
    let key = recommendation_cache_key(queries);
    if !force_refresh {
        if let Some(cached) = recommendation_cache_get(&key) {
            return Ok(cached);
        }
    }

    let mut candidates: Vec<Track> = Vec::new();
    let mut last_error: Option<String> = None;
    let mut any_ok = false;

    for query in queries {
        match search_tracks(query.clone(), RECOMMENDATION_FETCH_LIMIT) {
            Ok(tracks) => {
                any_ok = true;
                candidates.extend(tracks);
            }
            Err(err) => last_error = Some(err),
        }
    }

    // Если по артистам/тегам ничего не нашлось, пробуем дефолтный непустой фид.
    let has_default = queries
        .iter()
        .any(|query| normalize_text(query) == DEFAULT_RECOMMENDATION_QUERY);
    if candidates.is_empty() && !has_default {
        match search_tracks(
            DEFAULT_RECOMMENDATION_QUERY.to_owned(),
            RECOMMENDATION_FETCH_LIMIT,
        ) {
            Ok(tracks) => {
                if !tracks.is_empty() {
                    any_ok = true;
                    candidates.extend(tracks);
                }
            }
            Err(err) => {
                if last_error.is_none() {
                    last_error = Some(err);
                }
            }
        }
    }

    if !any_ok && candidates.is_empty() {
        return Err(last_error.unwrap_or_else(|| {
            "Не удалось загрузить рекомендации SoundCloud".to_owned()
        }));
    }

    let mut seen = HashSet::new();
    candidates.retain(|track| seen.insert(track_dedup_key(track)));
    candidates.truncate(RECOMMENDATION_FETCH_LIMIT);
    recommendation_cache_put(key, candidates.clone());
    Ok(candidates)
}

fn filter_recommendations(
    candidates: Vec<Track>,
    exclude_keys: &HashSet<String>,
    limit: usize,
) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for track in candidates {
        let key = track_dedup_key(&track);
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

/// Подбирает рекомендации SoundCloud по артистам-сидам (или дефолтный фид),
/// исключая дубликаты и треки из `exclude_keys` (`artist|title`).
pub fn recommendations(
    seeds: &[String],
    exclude_keys: &HashSet<String>,
    limit: usize,
    force_refresh: bool,
) -> Result<Vec<Track>, String> {
    let queries = recommendation_queries(seeds);
    let candidates = fetch_recommendation_candidates(&queries, force_refresh)?;
    Ok(filter_recommendations(
        candidates,
        exclude_keys,
        limit.clamp(1, 75),
    ))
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
    fn extracts_client_id_and_parses_community_playlists() {
        let html = r#"<html><script>window.__sc_hydration = [{"hydratable":"geoip","data":{}},{"hydratable":"apiClient","data":{"id":"cid123","isExpiring":true}}];</script></html>"#;
        assert_eq!(extract_client_id(html).as_deref(), Some("cid123"));

        let api_json = r#"{
            "collection": [
                {
                    "id": 77,
                    "title": "Set",
                    "permalink_url": "https://soundcloud.com/user/sets/set",
                    "track_count": 4,
                    "playback_count": 123,
                    "artwork_url": "https://i1.sndcdn.com/artworks-a-large.jpg",
                    "user": {"username": "Author"},
                    "tracks": [
                        {"artwork_url": "https://i1.sndcdn.com/artworks-b-large.jpg"},
                        {"artwork_url": "https://i1.sndcdn.com/artworks-c-large.jpg"},
                        {"artwork_url": "https://i1.sndcdn.com/artworks-d-large.jpg"},
                        {"artwork_url": "https://i1.sndcdn.com/artworks-e-large.jpg"}
                    ]
                }
            ]
        }"#;
        let playlists = parse_community_playlists(api_json, 12).unwrap();
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].id, "77");
        assert_eq!(playlists[0].author, "Author");
        assert_eq!(playlists[0].source, PlaylistSource::SoundCloud);
        assert_eq!(playlists[0].track_count, Some(4));
        assert_eq!(playlists[0].views, Some(123));
        assert_eq!(playlists[0].cover_urls.len(), 4);

        let flat_json = r#"{"entries":[
            {"id":"42","url":"https://soundcloud.com/some-user/my-cool-track"}
        ]}"#;
        let tracks = parse_tracks(flat_json).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "my cool track");
        assert_eq!(tracks[0].artist, "some user");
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

    fn rec_track(id: &str, artist: &str, title: &str) -> Track {
        Track {
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: String::new(),
            duration_secs: 60,
            source: TrackSource::SoundCloud {
                id: id.to_owned(),
                url: format!("https://soundcloud.com/{id}"),
            },
            cover_art: None,
            cover_url: None,
        }
    }

    #[test]
    fn recommendation_queries_dedupe_and_use_default() {
        assert_eq!(recommendation_queries(&[]), vec!["electronic".to_owned()]);
        let queries = recommendation_queries(&[
            "  Artist One ".to_owned(),
            "artist one".to_owned(),
            "Artist Two".to_owned(),
        ]);
        assert_eq!(queries, vec!["Artist One".to_owned(), "Artist Two".to_owned()]);
    }

    #[test]
    fn filter_recommendations_dedupes_and_excludes() {
        let candidates = vec![
            rec_track("1", "Artist", "Song"),
            rec_track("2", " artist ", "song"),
            rec_track("3", "Other", "Keep"),
            rec_track("4", "Excluded", "Nope"),
        ];
        let mut exclude = HashSet::new();
        exclude.insert(track_dedup_key(&rec_track("9", "Excluded", "Nope")));
        let filtered = filter_recommendations(candidates, &exclude, 10);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].title, "Song");
        assert_eq!(filtered[1].title, "Keep");
    }

    #[test]
    fn recommendation_cache_is_bounded() {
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
