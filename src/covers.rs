use std::path::{Path, PathBuf};
use std::process::Command;

use crate::models::{Track, TrackSource};

/// Каталог кэша обложек: `~/.cache/nmb/covers/` (с учётом XDG/переменных окружения).
pub fn covers_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("NMB_COVERS_CACHE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME") {
        if !cache_home.is_empty() {
            return PathBuf::from(cache_home).join("nmb/covers");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".cache/nmb/covers");
        }
    }
    std::env::temp_dir().join("nmb/covers")
}

/// Извлекает обложку локального файла через lofty.
/// Вызывается только для текущего трека при запуске воспроизведения.
pub fn load_local_cover(path: &Path) -> Option<Vec<u8>> {
    use lofty::prelude::*;

    let tagged_file = lofty::read_from_path(path).ok()?;
    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag())?;
    let picture = tag.pictures().first()?;
    let data = picture.data();
    if data.is_empty() {
        return None;
    }
    Some(data.to_vec())
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn sanitize_component(value: &str) -> String {
    let mut result = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            result.push(ch);
        } else {
            result.push('_');
        }
        if result.len() >= 64 {
            break;
        }
    }
    if result.is_empty() {
        "cover".to_owned()
    } else {
        result
    }
}

/// Путь к локальному файлу кэша для обложки сетевого трека.
pub fn cover_cache_path(track: &Track) -> Option<PathBuf> {
    let url = track.cover_url.as_deref()?.trim();
    if url.is_empty() {
        return None;
    }
    let key = match &track.source {
        TrackSource::Local(_) => return None,
        TrackSource::YouTube(id) => format!("yt_{}", sanitize_component(id)),
        TrackSource::SoundCloud { id, .. } => format!("sc_{}", sanitize_component(id)),
    };
    let hash = fnv1a(url.as_bytes());
    Some(covers_cache_dir().join(format!("{key}_{hash:016x}.img")))
}

fn fetch_url_bytes(url: &str) -> Option<Vec<u8>> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }

    if let Ok(output) = Command::new("curl")
        .args(["-L", "--fail", "--silent", "--show-error", "--max-time", "20", url])
        .output()
    {
        if output.status.success() && !output.stdout.is_empty() {
            return Some(output.stdout);
        }
    }

    if let Ok(output) = Command::new("wget")
        .args(["-q", "-O", "-", "--timeout=20", url])
        .output()
    {
        if output.status.success() && !output.stdout.is_empty() {
            return Some(output.stdout);
        }
    }

    eprintln!("[covers] не удалось скачать обложку: {url}");
    None
}

fn save_cache_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("Некорректный путь кэша обложек".to_owned());
    };
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("Не удалось создать каталог обложек {}: {err}", parent.display()))?;
    let tmp_name = path
        .file_name()
        .map(|name| format!(".{}.tmp", name.to_string_lossy()))
        .unwrap_or_else(|| ".cover.tmp".to_owned());
    let tmp_path = parent.join(tmp_name);
    std::fs::write(&tmp_path, bytes)
        .map_err(|err| format!("Не удалось записать обложку: {err}"))?;
    std::fs::rename(&tmp_path, path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("Не удалось сохранить обложку: {err}")
    })
}

/// Загружает байты обложки для трека: локально через lofty или из сетевого кэша.
/// Функция блокирующая — вызывается из фонового потока.
pub fn load_cover_bytes(track: &Track) -> Option<Vec<u8>> {
    match &track.source {
        TrackSource::Local(path) => load_local_cover(path),
        TrackSource::YouTube(_) | TrackSource::SoundCloud { .. } => {
            let cache_path = cover_cache_path(track)?;
            if let Ok(metadata) = std::fs::metadata(&cache_path) {
                if metadata.is_file() && metadata.len() > 0 {
                    if let Ok(bytes) = std::fs::read(&cache_path) {
                        if !bytes.is_empty() {
                            return Some(bytes);
                        }
                    }
                }
            }

            let url = track.cover_url.as_deref()?.trim();
            let bytes = fetch_url_bytes(url)?;
            if let Err(err) = save_cache_file(&cache_path, &bytes) {
                eprintln!("[covers] {err}");
            }
            Some(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn remote_cache_path_is_stable_and_source_specific() {
        let yt = Track {
            title: "T".to_owned(),
            artist: "A".to_owned(),
            duration_secs: 1,
            source: TrackSource::YouTube("abc".to_owned()),
            cover_art: None,
            cover_url: Some("https://img.example/1.jpg".to_owned()),
        };
        let sc = Track {
            source: TrackSource::SoundCloud {
                id: "abc".to_owned(),
                url: "https://soundcloud.com/x/y".to_owned(),
            },
            ..yt.clone()
        };
        let yt_path = cover_cache_path(&yt).unwrap();
        let sc_path = cover_cache_path(&sc).unwrap();
        assert_ne!(yt_path, sc_path);
        assert!(yt_path.to_string_lossy().contains("yt_abc_"));
        assert!(sc_path.to_string_lossy().contains("sc_abc_"));

        let local = Track {
            source: TrackSource::Local(PathBuf::from("/tmp/a.mp3")),
            cover_art: Some(Arc::from(&b"x"[..])),
            ..yt
        };
        assert!(cover_cache_path(&local).is_none());
    }
}
