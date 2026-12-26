use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::ColorImage;

use crate::models::{Track, TrackSource};

/// Размер, до которого уменьшается обложка перед загрузкой в текстуру.
pub const COVER_THUMB_SIZE: u32 = 128;

/// Размер текстуры обложки карточек и шапки плейлиста.
pub const PLAYLIST_COVER_SIZE: u32 = 160;

/// Полноразмерная обложка для экрана Now Playing и страницы артиста.
pub const COVER_FULL_SIZE: u32 = 512;

/// Максимум декодированных обложек, держим их в памяти (LRU-подобный сброс).
const MEMORY_COVER_LIMIT: usize = 256;

fn memory_cache() -> &'static Mutex<HashMap<String, Arc<ColorImage>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<ColorImage>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ключ обложки в памяти: источник + URL + запрошенный размер.
pub fn cover_memory_key(track: &Track, size: u32) -> String {
    let source_id = match &track.source {
        TrackSource::Local(path) => format!("local:{}", path.display()),
        TrackSource::YouTube(id) => format!("yt:{id}"),
        TrackSource::SoundCloud { id, .. } => format!("sc:{id}"),
    };
    format!(
        "{source_id}|{}|{size}",
        track.cover_url.as_deref().unwrap_or_default()
    )
}

fn source_prefix(track: &Track) -> String {
    match &track.source {
        TrackSource::Local(path) => format!("local:{}|", path.display()),
        TrackSource::YouTube(id) => format!("yt:{id}|"),
        TrackSource::SoundCloud { id, .. } => format!("sc:{id}|"),
    }
}

/// Возвращает уже декодированную обложку из памяти (без диска/сети).
pub fn memory_cover(track: &Track, size: u32) -> Option<ColorImage> {
    let key = cover_memory_key(track, size);
    let cache = memory_cache().lock().ok()?;
    cache.get(&key).map(|image| (**image).clone())
}

fn store_memory_cover(track: &Track, size: u32, image: ColorImage) {
    let key = cover_memory_key(track, size);
    if let Ok(mut cache) = memory_cache().lock() {
        if cache.len() >= MEMORY_COVER_LIMIT {
            cache.clear();
        }
        cache.insert(key, Arc::new(image));
    }
}

/// Удаляет обложки конкретного трека из памяти (любые размеры).
pub fn forget_cover(track: &Track) {
    let prefix = source_prefix(track);
    if let Ok(mut cache) = memory_cache().lock() {
        cache.retain(|key, _| !key.starts_with(&prefix));
    }
}

/// Полностью очищает кэш декодированных обложек в памяти.
pub fn clear_memory_covers() {
    if let Ok(mut cache) = memory_cache().lock() {
        cache.clear();
    }
}

/// Извлекает первую картинку из тегов локального файла через lofty.
/// Вызывается лениво и только в фоновом потоке при запуске трека.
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

fn cover_cache_id(track: &Track) -> Option<String> {
    match &track.source {
        TrackSource::Local(_) => None,
        TrackSource::YouTube(id) => {
            let id = id.trim();
            (!id.is_empty()).then(|| sanitize_component(id))
        }
        TrackSource::SoundCloud { id, .. } => {
            let id = id.trim();
            (!id.is_empty()).then(|| sanitize_component(id))
        }
    }
}

/// Итоговый URL обложки с учётом запрошенного размера.
/// Для списков SoundCloud/YouTube отдаётся компактное превью,
/// для крупных обложек — более качественный вариант.
pub fn effective_cover_url(track: &Track, size: u32) -> Option<String> {
    let raw = track.cover_url.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if matches!(track.source, TrackSource::Local(_)) {
        return Some(raw.to_owned());
    }
    let full = size > PLAYLIST_COVER_SIZE;
    Some(match &track.source {
        TrackSource::SoundCloud { .. } => {
            crate::soundcloud::cover_url_for_size(raw, full)
        }
        TrackSource::YouTube(_) => crate::youtube::cover_url_for_size(raw, full),
        TrackSource::Local(_) => raw.to_owned(),
    })
}

/// Путь к файлу обложки на диске с учётом размера: компактные превью и
/// полноразмерные версии хранятся раздельно (`{id}.img` и `{id}_full.img`).
fn cover_cache_path_for_size(cache_dir: &Path, track: &Track, size: u32) -> Option<PathBuf> {
    if size <= PLAYLIST_COVER_SIZE {
        return cover_cache_path_in(cache_dir, track);
    }
    let id = cover_cache_id(track)?;
    let dir = crate::cache::covers_dir(cache_dir);
    for ext in ["img", "jpg", "jpeg", "png"] {
        let candidate = dir.join(format!("{id}_full.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    Some(dir.join(format!("{id}_full.img")))
}

/// Ищет существительный файл обложки в `{cache_dir}/covers/` среди
/// поддерживаемых расширений; если файла ещё нет, возвращает путь `{id}.img`.
pub fn cover_cache_path_in(cache_dir: &Path, track: &Track) -> Option<PathBuf> {
    let id = cover_cache_id(track)?;
    let dir = crate::cache::covers_dir(cache_dir);
    for ext in ["img", "jpg", "jpeg", "png"] {
        let candidate = dir.join(format!("{id}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    Some(dir.join(format!("{id}.img")))
}

fn fetch_url_bytes(url: &str) -> Option<Vec<u8>> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }

    if let Ok(output) = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "20",
            url,
        ])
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

/// Загружает байты обложки трека: локально через lofty или из сетевого кэша
/// (`{cache_dir}/covers/{id}.img` с запасными `.jpg`/`.png`). Для сетевых
/// треков URL выбирается по размеру (компактное превью / оригинал).
fn load_cover_bytes_for_size(cache_dir: &Path, track: &Track, size: u32) -> Option<Vec<u8>> {
    match &track.source {
        TrackSource::Local(path) => load_local_cover(path),
        TrackSource::YouTube(_) | TrackSource::SoundCloud { .. } => {
            let url = effective_cover_url(track, size)?;
            let cache_path = cover_cache_path_for_size(cache_dir, track, size)?;
            if let Ok(metadata) = std::fs::metadata(&cache_path) {
                if metadata.is_file() && metadata.len() > 0 {
                    if let Ok(bytes) = std::fs::read(&cache_path) {
                        if !bytes.is_empty() {
                            return Some(bytes);
                        }
                    }
                }
            }

            let bytes = fetch_url_bytes(&url)?;
            if let Err(err) = save_cache_file(&cache_path, &bytes) {
                eprintln!("[covers] {err}");
            }
            Some(bytes)
        }
    }
}

/// Декодирует байты обложки и уменьшает её до `size x size` (ColorImage).
/// Выполняется в фоновом потоке, чтобы не декодировать картинки в UI-потоке.
fn decode_cover_image_to(bytes: &[u8], size: u32) -> Option<ColorImage> {
    let image = image::load_from_memory(bytes).ok()?;
    let resized = image.resize_to_fill(size, size, image::imageops::FilterType::Lanczos3);
    let rgba = resized.to_rgba8();
    let dimensions = [rgba.width() as usize, rgba.height() as usize];
    if dimensions[0] == 0 || dimensions[1] == 0 {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied(dimensions, rgba.as_raw()))
}

/// Полный путь фоновой загрузки обложки: проверить память, затем получить байты
/// (lofty / диск / HTTP с таймаутом), декодировать и запомнить в памяти.
pub fn load_cover_image_sized(cache_dir: &Path, track: &Track, size: u32) -> Option<ColorImage> {
    let size = size.max(1);
    if let Some(cached) = memory_cover(track, size) {
        return Some(cached);
    }
    let bytes = load_cover_bytes_for_size(cache_dir, track, size)?;
    let image = decode_cover_image_to(&bytes, size)?;
    store_memory_cover(track, size, image.clone());
    Some(image)
}

/// Как `load_cover_image_sized`, но размер по умолчанию — превью списков.
#[allow(dead_code)]
pub fn load_cover_image(cache_dir: &Path, track: &Track) -> Option<ColorImage> {
    load_cover_image_sized(cache_dir, track, COVER_THUMB_SIZE)
}

/// Загружает и декодирует только уже доступную локально обложку: тег локального
/// файла или существующий файл в `{cache_dir}/covers/` (без сетевых запросов).
pub fn load_cached_cover_image(cache_dir: &Path, track: &Track) -> Option<ColorImage> {
    if let Some(cached) = memory_cover(track, COVER_THUMB_SIZE) {
        return Some(cached);
    }
    let bytes = match &track.source {
        TrackSource::Local(path) => load_local_cover(path)?,
        TrackSource::YouTube(_) | TrackSource::SoundCloud { .. } => {
            let cache_path = cover_cache_path_in(cache_dir, track)?;
            if !cache_path.is_file() {
                return None;
            }
            let bytes = std::fs::read(cache_path).ok()?;
            if bytes.is_empty() {
                return None;
            }
            bytes
        }
    };
    let image = decode_cover_image_to(&bytes, COVER_THUMB_SIZE)?;
    store_memory_cover(track, COVER_THUMB_SIZE, image.clone());
    Some(image)
}

/// Полностью удаляет файлы обложек трека (превью и полноразмерную) и память.
pub fn remove_cover_for_track(cache_dir: &Path, track: &Track) {
    forget_cover(track);
    if let Some(base) = cover_cache_path_in(cache_dir, track) {
        let _ = std::fs::remove_file(&base);
    }
    if let Some(full) = cover_cache_path_for_size(cache_dir, track, COVER_FULL_SIZE) {
        let _ = std::fs::remove_file(&full);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn online_track(source: TrackSource) -> Track {
        Track {
            title: "T".to_owned(),
            artist: "A".to_owned(),
            duration_secs: 1,
            source,
            cover_art: None,
            cover_url: Some("https://img.example/1.jpg".to_owned()),
        }
    }

    #[test]
    fn cover_cache_path_uses_id_and_finds_existing_extensions() {
        let base = std::env::temp_dir().join(format!(
            "nmb-covers-path-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let yt = online_track(TrackSource::YouTube("yt123".to_owned()));
        let sc = online_track(TrackSource::SoundCloud {
            id: "sc456".to_owned(),
            url: "https://soundcloud.com/x/y".to_owned(),
        });
        assert_eq!(
            cover_cache_path_in(&base, &yt).unwrap(),
            base.join("covers/yt123.img")
        );
        assert_eq!(
            cover_cache_path_in(&base, &sc).unwrap(),
            base.join("covers/sc456.img")
        );
        let local = Track {
            source: TrackSource::Local(PathBuf::from("/tmp/a.mp3")),
            ..yt.clone()
        };
        assert!(cover_cache_path_in(&base, &local).is_none());

        let covers = base.join("covers");
        std::fs::create_dir_all(&covers).unwrap();
        std::fs::write(covers.join("sc456.jpg"), b"jpg").unwrap();
        assert_eq!(
            cover_cache_path_in(&base, &sc).unwrap(),
            covers.join("sc456.jpg")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cached_cover_is_decoded_and_resized_to_128() {
        let base = std::env::temp_dir().join(format!(
            "nmb-covers-decode-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let track = online_track(TrackSource::YouTube("vid777".to_owned()));
        let path = cover_cache_path_in(&base, &track).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let source = image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&path, bytes.into_inner()).unwrap();

        let decoded = load_cover_image(&base, &track).unwrap();
        assert_eq!(decoded.size, [128, 128]);
        // Второй вызов должен обслуживаться из памяти.
        let again = load_cover_image(&base, &track).unwrap();
        assert_eq!(again.size, [128, 128]);
        forget_cover(&track);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn effective_url_uses_compact_and_full_variants() {
        let sc = online_track(TrackSource::SoundCloud {
            id: "1".to_owned(),
            url: "https://soundcloud.com/a/b".to_owned(),
        });
        let mut sc = sc;
        sc.cover_url =
            Some("https://i1.sndcdn.com/artworks-abc-large.jpg".to_owned());
        let thumb = effective_cover_url(&sc, COVER_THUMB_SIZE).unwrap();
        assert!(thumb.contains("t300x300"), "thumb url: {thumb}");
        let full = effective_cover_url(&sc, COVER_FULL_SIZE).unwrap();
        assert!(full.contains("t500x500"), "full url: {full}");

        let mut yt = online_track(TrackSource::YouTube("vid".to_owned()));
        yt.cover_url = Some("https://i.ytimg.com/vi/vid/hqdefault.jpg".to_owned());
        let thumb = effective_cover_url(&yt, COVER_THUMB_SIZE).unwrap();
        assert!(thumb.ends_with("mqdefault.jpg"), "thumb url: {thumb}");
        let full = effective_cover_url(&yt, COVER_FULL_SIZE).unwrap();
        assert!(full.ends_with("hqdefault.jpg"), "full url: {full}");
    }
}
