use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::models::{Track, TrackSource};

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
