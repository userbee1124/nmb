use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use walkdir::WalkDir;

use crate::models::{Track, TrackSource};

/// Шаблон прогресса `yt-dlp`: байты, точный размер и оценка размера (могут быть `NA`).
pub const YT_DLP_PROGRESS_TEMPLATE: &str = "download:PROGRESS %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s";

/// Текущий/недавний прогресс загрузки трека в кэш.
#[derive(Clone, Debug, PartialEq)]
pub struct CacheProgress {
    pub track_id: String,
    pub title: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: f64,
    pub eta_secs: Option<u64>,
    pub updated_at: SystemTime,
}

struct ProgressTracker {
    track_id: String,
    title: String,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    speed_bps: f64,
    has_speed: bool,
    last_sample: Instant,
    last_bytes: u64,
}

impl ProgressTracker {
    fn new(track_id: String, title: String) -> Self {
        let now = Instant::now();
        Self {
            track_id,
            title,
            downloaded_bytes: 0,
            total_bytes: None,
            speed_bps: 0.0,
            has_speed: false,
            last_sample: now,
            last_bytes: 0,
        }
    }

    fn update(&mut self, downloaded_bytes: u64, total_bytes: Option<u64>, now: Instant) {
        self.downloaded_bytes = downloaded_bytes;
        self.total_bytes = total_bytes.filter(|total| *total > 0);
        if downloaded_bytes < self.last_bytes {
            // Новый проход/повтор после ошибки — сбрасываем базу скорости.
            self.last_bytes = downloaded_bytes;
            self.last_sample = now;
        }
        let elapsed = now.saturating_duration_since(self.last_sample);
        if elapsed >= Duration::from_millis(100) {
            let dt = elapsed.as_secs_f64();
            let delta = downloaded_bytes.saturating_sub(self.last_bytes) as f64;
            let instant_speed = delta / dt;
            if !self.has_speed {
                self.speed_bps = instant_speed;
                self.has_speed = true;
            } else {
                // EMA с постоянной времени ~1 с: сглаживает рывки, но быстро реагирует.
                let alpha = 1.0 - (-dt).exp();
                self.speed_bps += alpha * (instant_speed - self.speed_bps);
            }
            self.last_bytes = downloaded_bytes;
            self.last_sample = now;
        }
    }

    fn snapshot(&self) -> CacheProgress {
        let speed_bps = if self.speed_bps.is_finite() && self.speed_bps > 0.0 {
            self.speed_bps
        } else {
            0.0
        };
        let eta_secs = self.total_bytes.and_then(|total| {
            if speed_bps <= 0.0 {
                return None;
            }
            let remaining = total.saturating_sub(self.downloaded_bytes);
            Some((remaining as f64 / speed_bps).ceil() as u64)
        });
        CacheProgress {
            track_id: self.track_id.clone(),
            title: self.title.clone(),
            downloaded_bytes: self.downloaded_bytes,
            total_bytes: self.total_bytes,
            speed_bps,
            eta_secs,
            updated_at: SystemTime::now(),
        }
    }
}

fn progress_trackers() -> &'static Mutex<Vec<ProgressTracker>> {
    static TRACKERS: OnceLock<Mutex<Vec<ProgressTracker>>> = OnceLock::new();
    TRACKERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Начинает (или перезапускает) отслеживание прогресса трека.
pub fn begin_cache_progress(track_id: &str, title: &str) {
    let Ok(mut trackers) = progress_trackers().lock() else {
        return;
    };
    trackers.retain(|tracker| tracker.track_id != track_id);
    let title = if title.trim().is_empty() {
        track_id.to_owned()
    } else {
        title.to_owned()
    };
    trackers.push(ProgressTracker::new(track_id.to_owned(), title));
}

/// Обновляет прогресс скачивания трека (потокобезопасно, без блокировки UI).
pub fn report_cache_progress(track_id: &str, downloaded_bytes: u64, total_bytes: Option<u64>) {
    let Ok(mut trackers) = progress_trackers().lock() else {
        return;
    };
    let now = Instant::now();
    if let Some(tracker) = trackers.iter_mut().find(|tracker| tracker.track_id == track_id) {
        tracker.update(downloaded_bytes, total_bytes, now);
    } else {
        let mut tracker = ProgressTracker::new(track_id.to_owned(), track_id.to_owned());
        tracker.update(downloaded_bytes, total_bytes, now);
        trackers.push(tracker);
    }
}

/// Убирает завершённую (или прерванную) задачу из активного реестра.
pub fn finish_cache_progress(track_id: &str) {
    let Ok(mut trackers) = progress_trackers().lock() else {
        return;
    };
    trackers.retain(|tracker| tracker.track_id != track_id);
}

/// Потокобезопасный снимок активных загрузок для UI.
pub fn cache_progress_snapshot() -> Vec<CacheProgress> {
    let Ok(trackers) = progress_trackers().lock() else {
        return Vec::new();
    };
    trackers.iter().map(ProgressTracker::snapshot).collect()
}

/// Разбирает строку `PROGRESS <downloaded> <total> <estimate>` от `yt-dlp`.
pub fn parse_yt_dlp_progress_line(line: &str) -> Option<(u64, Option<u64>)> {
    let rest = line.trim().strip_prefix("PROGRESS ")?;
    let mut parts = rest.split_whitespace();
    let downloaded = parts.next()?.parse::<u64>().ok()?;
    let total = parts.next().and_then(|value| value.parse::<u64>().ok());
    let estimate = parts.next().and_then(|value| value.parse::<u64>().ok());
    Some((downloaded, total.or(estimate)))
}

fn format_compact_number(value: f64) -> String {
    if value >= 10.0 {
        format!("{value:.0}")
    } else {
        let text = format!("{value:.1}");
        text.trim_end_matches(".0").to_owned()
    }
}

fn format_bytes_short(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{}GB", format_compact_number(value / GB))
    } else if value >= MB {
        format!("{}MB", format_compact_number(value / MB))
    } else if value >= KB {
        format!("{}KB", format_compact_number(value / KB))
    } else {
        format!("{bytes}B")
    }
}

fn format_eta(eta_secs: u64) -> String {
    if eta_secs < 60 {
        format!("~{eta_secs}s")
    } else {
        format!("~{}m {}s", eta_secs / 60, eta_secs % 60)
    }
}

/// Форматирует прогресс в строку вида `11MB/50MB | 1MB/s (~39s)`.
pub fn format_cache_progress(progress: &CacheProgress) -> String {
    let downloaded = format_bytes_short(progress.downloaded_bytes);
    let total = match progress.total_bytes {
        Some(total) if total > 0 => format_bytes_short(total),
        _ => "?".to_owned(),
    };
    let mut text = format!("{downloaded}/{total}");
    if progress.speed_bps.is_finite() && progress.speed_bps > 0.0 {
        let speed = format!("{}/s", format_bytes_short(progress.speed_bps.round() as u64));
        text.push_str(" | ");
        text.push_str(&speed);
        let eta = progress.eta_secs.or_else(|| {
            let total = progress.total_bytes.filter(|total| *total > 0)?;
            let remaining = total.saturating_sub(progress.downloaded_bytes);
            Some((remaining as f64 / progress.speed_bps).ceil() as u64)
        });
        if progress.total_bytes.is_some() {
            if let Some(eta) = eta {
                text.push_str(&format!(" ({})", format_eta(eta)));
            }
        }
    }
    text
}

/// Доля выполненной загрузки 0..=1 (0, если общий размер неизвестен).
pub fn cache_progress_fraction(progress: &CacheProgress) -> f32 {
    let Some(total) = progress.total_bytes.filter(|total| *total > 0) else {
        return 0.0;
    };
    (progress.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32
}

/// Базовый каталог кэша приложения: `~/.cache/nmb` (с учётом XDG/переменных окружения).
pub fn default_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("NMB_CACHE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME") {
        if !cache_home.is_empty() {
            return PathBuf::from(cache_home).join("nmb");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".cache/nmb");
        }
    }
    std::env::temp_dir().join("nmb")
}

pub fn soundcloud_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("soundcloud")
}

pub fn youtube_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("youtube")
}

pub fn covers_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("covers")
}

/// Рекурсивно считает размер всех файлов в папке. Отсутствующая папка даёт 0.
pub fn dir_size_bytes(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    WalkDir::new(path)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok())
        .fold(0_u64, |total, metadata| total.saturating_add(metadata.len()))
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Удаляет все файлы из `soundcloud/`, `youtube/` и `covers/` внутри `cache_dir`.
/// Файл `exclude_audio` (например, текущий играющий трек) не удаляется.
/// Возвращает `(количество удалённых файлов, освобождено байт)`.
pub fn clear_all_cache(
    cache_dir: &Path,
    exclude_audio: Option<&Path>,
) -> Result<(usize, u64), String> {
    let mut removed_files = 0_usize;
    let mut removed_bytes = 0_u64;

    for subdir in [
        soundcloud_dir(cache_dir),
        youtube_dir(cache_dir),
        covers_dir(cache_dir),
    ] {
        if !subdir.exists() {
            continue;
        }
        // Удаляем по мере обхода, не собирая все пути в память.
        for entry in WalkDir::new(&subdir) {
            let entry = entry.map_err(|err| {
                format!(
                    "Не удалось прочитать кэш {}: {err}",
                    subdir.display()
                )
            })?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            if exclude_audio.is_some_and(|excluded| same_path(&path, excluded)) {
                continue;
            }
            let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            std::fs::remove_file(&path).map_err(|err| {
                format!("Не удалось удалить файл кэша {}: {err}", path.display())
            })?;
            removed_files += 1;
            removed_bytes = removed_bytes.saturating_add(size);
        }
    }

    Ok((removed_files, removed_bytes))
}

fn valid_cache_id(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
}

/// Путь к кэшированному аудиофайлу для сетевого трека.
/// Для локальных треков всегда возвращает `None`.
pub fn track_cache_path(cache_dir: &Path, track: &Track) -> Option<PathBuf> {
    match &track.source {
        TrackSource::Local(_) => None,
        TrackSource::YouTube(id) if valid_cache_id(id) => {
            Some(youtube_dir(cache_dir).join(format!("{}.mp3", id.trim())))
        }
        TrackSource::YouTube(_) => None,
        TrackSource::SoundCloud { id, .. } if valid_cache_id(id) => {
            Some(soundcloud_dir(cache_dir).join(format!("sc_{}.mp3", id.trim())))
        }
        TrackSource::SoundCloud { .. } => None,
    }
}

/// Проверяет, что для сетевого трека уже есть непустой кэшированный аудиофайл.
pub fn is_track_cached(cache_dir: &Path, track: &Track) -> bool {
    let Some(path) = track_cache_path(cache_dir, track) else {
        return false;
    };
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.len() > 0)
        .unwrap_or(false)
}

/// Удаляет из кэша аудиофайл конкретного трека и его обложку (если есть).
/// Для локальных треков ничего не делает и возвращает `Ok(false)`.
/// Если этот файл сейчас воспроизводится, возвращает ошибку.
pub fn remove_track_from_cache(
    cache_dir: &Path,
    track: &Track,
    current_playing_path: Option<&Path>,
) -> Result<bool, String> {
    let Some(audio_path) = track_cache_path(cache_dir, track) else {
        return Ok(false);
    };

    if current_playing_path.is_some_and(|playing| same_path(&audio_path, playing)) {
        return Err("Сначала остановите этот трек".to_owned());
    }

    let mut removed = false;

    match std::fs::metadata(&audio_path) {
        Ok(metadata) if metadata.is_file() => {
            std::fs::remove_file(&audio_path).map_err(|err| {
                format!(
                    "Не удалось удалить аудиофайл кэша {}: {err}",
                    audio_path.display()
                )
            })?;
            removed = true;
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "Не удалось проверить аудиофайл кэша {}: {err}",
                audio_path.display()
            ));
        }
    }

    if let Some(cover_path) = crate::covers::cover_cache_path_in(cache_dir, track) {
        match std::fs::metadata(&cover_path) {
            Ok(metadata) if metadata.is_file() => {
                std::fs::remove_file(&cover_path).map_err(|err| {
                    format!(
                        "Не удалось удалить обложку из кэша {}: {err}",
                        cover_path.display()
                    )
                })?;
                removed = true;
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "Не удалось проверить обложку в кэше {}: {err}",
                    cover_path.display()
                ));
            }
        }
    }

    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TrackSource;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nmb-cache-{name}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn track(source: TrackSource, cover_url: Option<&str>) -> Track {
        Track {
            title: "Track".to_owned(),
            artist: "Artist".to_owned(),
            album: String::new(),
            duration_secs: 120,
            source,
            cover_art: None,
            cover_url: cover_url.map(str::to_owned),
        }
    }

    #[test]
    fn dir_size_is_recursive_and_missing_is_zero() {
        let base = temp_dir("size");
        assert_eq!(dir_size_bytes(&base.join("missing")), 0);
        std::fs::create_dir_all(base.join("a/b")).unwrap();
        std::fs::write(base.join("a/one.bin"), [1_u8; 10]).unwrap();
        std::fs::write(base.join("a/b/two.bin"), [2_u8; 7]).unwrap();
        assert_eq!(dir_size_bytes(&base), 17);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn track_cache_paths_and_is_cached() {
        let base = temp_dir("paths");
        let yt = track(TrackSource::YouTube("vid123".to_owned()), None);
        let sc = track(
            TrackSource::SoundCloud {
                id: "42".to_owned(),
                url: "https://soundcloud.com/a/b".to_owned(),
            },
            None,
        );
        let local = track(TrackSource::Local(base.join("x.mp3")), None);
        assert_eq!(
            track_cache_path(&base, &yt),
            Some(base.join("youtube/vid123.mp3"))
        );
        assert_eq!(
            track_cache_path(&base, &sc),
            Some(base.join("soundcloud/sc_42.mp3"))
        );
        assert_eq!(track_cache_path(&base, &local), None);
        assert!(!is_track_cached(&base, &yt));

        std::fs::create_dir_all(base.join("youtube")).unwrap();
        std::fs::write(base.join("youtube/vid123.mp3"), b"audio").unwrap();
        assert!(is_track_cached(&base, &yt));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_track_removes_audio_and_cover_but_not_playing() {
        let base = temp_dir("remove");
        let sc = track(
            TrackSource::SoundCloud {
                id: "7".to_owned(),
                url: "https://soundcloud.com/a/b".to_owned(),
            },
            Some("https://img.example/cover.jpg"),
        );
        let audio = track_cache_path(&base, &sc).unwrap();
        let cover = crate::covers::cover_cache_path_in(&base, &sc).unwrap();
        std::fs::create_dir_all(audio.parent().unwrap()).unwrap();
        std::fs::create_dir_all(cover.parent().unwrap()).unwrap();
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(&cover, b"cover").unwrap();

        let err = remove_track_from_cache(&base, &sc, Some(&audio)).unwrap_err();
        assert!(err.contains("Сначала остановите этот трек"));
        assert!(audio.is_file());

        assert!(remove_track_from_cache(&base, &sc, Some(&base.join("other"))).unwrap());
        assert!(!audio.exists());
        assert!(!cover.exists());
        assert!(!remove_track_from_cache(&base, &sc, None).unwrap());

        let local_file = base.join("local.mp3");
        std::fs::write(&local_file, b"local").unwrap();
        let local = track(TrackSource::Local(local_file.clone()), None);
        assert!(!remove_track_from_cache(&base, &local, None).unwrap());
        assert!(local_file.is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn formats_cache_progress_with_speed_and_eta() {
        let progress = CacheProgress {
            track_id: "yt:abc".to_owned(),
            title: "Track".to_owned(),
            downloaded_bytes: 11 * 1024 * 1024,
            total_bytes: Some(50 * 1024 * 1024),
            speed_bps: 1024.0 * 1024.0,
            eta_secs: Some(39),
            updated_at: SystemTime::now(),
        };
        assert_eq!(format_cache_progress(&progress), "11MB/50MB | 1MB/s (~39s)");

        let unknown_total = CacheProgress {
            total_bytes: None,
            eta_secs: None,
            ..progress.clone()
        };
        assert_eq!(format_cache_progress(&unknown_total), "11MB/? | 1MB/s");

        let long_eta = CacheProgress {
            eta_secs: Some(130),
            ..progress
        };
        assert_eq!(format_cache_progress(&long_eta), "11MB/50MB | 1MB/s (~2m 10s)");
    }

    #[test]
    fn parses_yt_dlp_progress_line() {
        assert_eq!(
            parse_yt_dlp_progress_line("PROGRESS 1024 2048 NA"),
            Some((1024, Some(2048)))
        );
        assert_eq!(
            parse_yt_dlp_progress_line("PROGRESS 1024 NA 4096"),
            Some((1024, Some(4096)))
        );
        assert_eq!(
            parse_yt_dlp_progress_line("PROGRESS 512 NA NA"),
            Some((512, None))
        );
        assert_eq!(parse_yt_dlp_progress_line("[download] 10%"), None);
    }

    #[test]
    fn tracker_smooths_speed_and_estimates_eta() {
        let start = Instant::now();
        let mut tracker = ProgressTracker::new("yt:1".to_owned(), "Title".to_owned());
        tracker.last_sample = start;
        tracker.update(1_000_000, Some(2_000_000), start + Duration::from_secs(1));
        let first = tracker.snapshot();
        assert!((first.speed_bps - 1_000_000.0).abs() < 1.0);
        assert_eq!(first.eta_secs, Some(1));

        tracker.update(1_500_000, Some(2_000_000), start + Duration::from_secs(2));
        let second = tracker.snapshot();
        assert!(second.speed_bps > 0.0);
        assert!(second.speed_bps < 1_000_000.0);
        assert_eq!(second.eta_secs, Some(1));
    }

    #[test]
    fn clear_all_cache_skips_excluded_audio() {
        let base = temp_dir("clear");
        let sc_file = base.join("soundcloud/sc_1.mp3");
        let yt_file = base.join("youtube/vid.mp3");
        let cover_file = base.join("covers/c.img");
        let other_file = base.join("other/keep.bin");
        for file in [&sc_file, &yt_file, &cover_file, &other_file] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"12345").unwrap();
        }

        let (files, bytes) = clear_all_cache(&base, Some(&yt_file)).unwrap();
        assert_eq!(files, 2);
        assert_eq!(bytes, 10);
        assert!(sc_file.exists() == false);
        assert!(!cover_file.exists());
        assert!(yt_file.is_file());
        assert!(other_file.is_file());

        let (files, bytes) = clear_all_cache(&base, None).unwrap();
        assert_eq!(files, 1);
        assert_eq!(bytes, 5);
        assert!(!yt_file.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
