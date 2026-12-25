//! Лёгкая локализация интерфейса без сторонних крейтов переводов.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

/// Язык интерфейса. По умолчанию — английский.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Language {
    #[default]
    En,
    Ru,
}

impl Language {
    pub fn tr(self) -> &'static Strings {
        match self {
            Language::En => &EN,
            Language::Ru => &RU,
        }
    }
}

/// Все строки интерфейса для выбранного языка.
pub struct Strings {
    // Вкладки
    pub tab_local: &'static str,
    pub tab_youtube: &'static str,
    pub tab_soundcloud: &'static str,
    pub tab_queue: &'static str,
    pub tab_playlists: &'static str,
    pub tab_history: &'static str,
    pub tab_settings: &'static str,

    // Подсказки поиска
    pub search_local: &'static str,
    pub search_youtube: &'static str,
    pub search_soundcloud: &'static str,
    pub search_queue: &'static str,
    pub search_playlists: &'static str,
    pub search_history: &'static str,
    pub search_settings: &'static str,

    // Кнопки и действия
    pub play: &'static str,
    pub pause: &'static str,
    pub next: &'static str,
    pub prev: &'static str,
    pub search: &'static str,
    pub add_to_queue: &'static str,
    pub add_to_playlist: &'static str,
    pub add_to_playlist_button: &'static str,
    pub remove_from_cache: &'static str,
    pub cached_badge: &'static str,
    pub clear_all_cache: &'static str,
    pub clear_youtube_cache: &'static str,
    pub create_playlist: &'static str,
    pub rename: &'static str,
    pub delete: &'static str,
    pub clear_queue: &'static str,
    pub clear_history: &'static str,
    pub delete_playlist: &'static str,
    pub play_pause_tooltip: &'static str,
    pub shuffle: &'static str,
    pub repeat_one: &'static str,
    pub add_folder: &'static str,
    pub add_folder_button: &'static str,
    pub create_and_add: &'static str,
    pub cancel: &'static str,
    pub similar: &'static str,

    // Настройки
    pub theme: &'static str,
    pub custom_theme: &'static str,
    pub colors: &'static str,
    pub color_accent: &'static str,
    pub color_bg: &'static str,
    pub color_panels: &'static str,
    pub color_surface: &'static str,
    pub color_text_primary: &'static str,
    pub color_text_muted: &'static str,
    pub color_hover: &'static str,
    pub color_danger: &'static str,
    pub rounding: &'static str,
    pub spacing: &'static str,
    pub reset_theme: &'static str,
    pub language: &'static str,
    pub language_english: &'static str,
    pub language_russian: &'static str,
    pub cache: &'static str,
    pub cache_breakdown: &'static str,
    pub mb_unit: &'static str,
    pub folders: &'static str,
    pub cookies: &'static str,
    pub cookies_browser: &'static str,
    pub cookies_file: &'static str,

    // Статусы, подсказки и ошибки
    pub error: &'static str,
    pub error_audio_stream_ended: &'static str,
    pub error_no_new_audio: &'static str,
    pub status_searching: &'static str,
    pub status_caching: &'static str,
    pub status_done: &'static str,
    pub status_found: &'static str,
    pub status_empty_query: &'static str,
    pub status_ytdlp_missing: &'static str,
    pub status_youtube_cache_cleared: &'static str,
    pub status_cache_clear_failed: &'static str,
    pub status_cache_cleared: &'static str,
    pub status_track_removed_from_cache: &'static str,
    pub status_track_not_cached: &'static str,
    pub status_stop_track_first: &'static str,
    pub status_added_to_queue: &'static str,
    pub playlist_name_required: &'static str,
    pub scanning_folders: &'static str,
    pub no_folder_selected: &'static str,
    pub empty_youtube_prompt: &'static str,
    pub queue_empty: &'static str,
    pub playlists_empty: &'static str,
    pub playlist_empty: &'static str,
    pub playlist_dialog_empty: &'static str,
    pub already_added: &'static str,
    pub history_empty: &'static str,
    pub history_count: &'static str,
    pub dialog_add_to_playlist: &'static str,
    pub playlist_default_name: &'static str,
    pub now_playing_none: &'static str,
    pub select_track_hint: &'static str,
    pub unknown_artist: &'static str,
}

pub fn tr(lang: Language) -> &'static Strings {
    lang.tr()
}

static EN: Strings = Strings {
    tab_local: "Local",
    tab_youtube: "YouTube",
    tab_soundcloud: "SoundCloud",
    tab_queue: "Queue",
    tab_playlists: "Playlists",
    tab_history: "History",
    tab_settings: "Settings",

    search_local: "Search local library…",
    search_youtube: "Paste a YouTube link…",
    search_soundcloud: "Search SoundCloud…",
    search_queue: "Search queue…",
    search_playlists: "New playlist name…",
    search_history: "Search history…",
    search_settings: "Settings",

    play: "Play",
    pause: "Pause",
    next: "Next",
    prev: "Previous",
    search: "Search",
    add_to_queue: "Add to queue",
    add_to_playlist: "Add to playlist",
    add_to_playlist_button: "+ Add to playlist",
    remove_from_cache: "Remove from cache",
    cached_badge: "× cache",
    clear_all_cache: "Clear all cache",
    clear_youtube_cache: "Clear YouTube cache",
    create_playlist: "Create playlist",
    rename: "Rename",
    delete: "Delete",
    clear_queue: "Clear queue",
    clear_history: "Clear history",
    delete_playlist: "Delete playlist",
    play_pause_tooltip: "Play / pause",
    shuffle: "Shuffle",
    repeat_one: "Repeat track",
    add_folder: "Add folder",
    add_folder_button: "+  Add folder",
    create_and_add: "Create and add",
    cancel: "Cancel",
    similar: "Similar",

    theme: "Theme",
    custom_theme: "Custom",
    colors: "Colors",
    color_accent: "Accent",
    color_bg: "Background",
    color_panels: "Panels",
    color_surface: "Surface",
    color_text_primary: "Primary text",
    color_text_muted: "Muted text",
    color_hover: "Hover",
    color_danger: "Error",
    rounding: "Rounding",
    spacing: "Spacing",
    reset_theme: "Reset to Mellow Dark",
    language: "Language",
    language_english: "English",
    language_russian: "Русский",
    cache: "Cache",
    cache_breakdown: "SoundCloud: {sc} | YouTube: {yt} | Covers: {covers} | Total: {total}",
    mb_unit: "MB",
    folders: "Folders",
    cookies: "Cookies",
    cookies_browser: "Cookies from browser",
    cookies_file: "Cookies file",

    error: "Error",
    error_audio_stream_ended: "Audio stream ended",
    error_no_new_audio: "No new audio files found in {folder}",
    status_searching: "Searching...",
    status_caching: "Downloading / caching...",
    status_done: "Done",
    status_found: "Found {count}",
    status_empty_query: "Empty search query",
    status_ytdlp_missing: "yt-dlp not found in PATH. Install yt-dlp and restart the player.",
    status_youtube_cache_cleared: "YouTube cache cleared",
    status_cache_clear_failed: "Failed to clear cache: {error}",
    status_cache_cleared: "Cleared: {files} files, freed {size}",
    status_track_removed_from_cache: "Track removed from cache",
    status_track_not_cached: "Track is not cached",
    status_stop_track_first: "Stop this track first",
    status_added_to_queue: "Added to queue",
    playlist_name_required: "Enter a playlist name",
    scanning_folders: "Scanning saved folders…",
    no_folder_selected: "No folder selected — click \"Add folder\"",
    empty_youtube_prompt: "Enter a query and click \"Search\"",
    queue_empty: "Queue is empty",
    playlists_empty: "No playlists yet — create the first one",
    playlist_empty: "No tracks in this playlist yet",
    playlist_dialog_empty: "No playlists yet — create a new one.",
    already_added: "{name} (already added)",
    history_empty: "History is empty",
    history_count: "Recently played: {count}",
    dialog_add_to_playlist: "Add to playlist",
    playlist_default_name: "Playlist {number}",
    now_playing_none: "Nothing playing",
    select_track_hint: "Select a track from the list",
    unknown_artist: "Unknown artist",
};

static RU: Strings = Strings {
    tab_local: "Локально",
    tab_youtube: "YouTube",
    tab_soundcloud: "SoundCloud",
    tab_queue: "Очередь",
    tab_playlists: "Плейлисты",
    tab_history: "История",
    tab_settings: "Настройки",

    search_local: "Поиск в библиотеке…",
    search_youtube: "Вставьте ссылку на YouTube…",
    search_soundcloud: "Поиск в SoundCloud…",
    search_queue: "Поиск в очереди…",
    search_playlists: "Название нового плейлиста…",
    search_history: "Поиск в истории…",
    search_settings: "Настройки",

    play: "Играть",
    pause: "Пауза",
    next: "Следующий",
    prev: "Предыдущий",
    search: "Найти",
    add_to_queue: "В очередь",
    add_to_playlist: "В плейлист",
    add_to_playlist_button: "+ В плейлист",
    remove_from_cache: "Удалить из кэша",
    cached_badge: "× кэш",
    clear_all_cache: "Очистить весь кэш",
    clear_youtube_cache: "Очистить кэш YouTube",
    create_playlist: "Создать плейлист",
    rename: "Переименовать",
    delete: "Удалить",
    clear_queue: "Очистить очередь",
    clear_history: "Очистить историю",
    delete_playlist: "Удалить плейлист",
    play_pause_tooltip: "Воспроизвести / пауза",
    shuffle: "Перемешать",
    repeat_one: "Повтор трека",
    add_folder: "Добавить папку",
    add_folder_button: "+  Добавить папку",
    create_and_add: "Создать и добавить",
    cancel: "Отмена",
    similar: "Похожее",

    theme: "Тема",
    custom_theme: "Своя",
    colors: "Цвета",
    color_accent: "Акцент",
    color_bg: "Фон",
    color_panels: "Панели",
    color_surface: "Поверхности",
    color_text_primary: "Основной текст",
    color_text_muted: "Второстепенный текст",
    color_hover: "Наведение",
    color_danger: "Ошибка",
    rounding: "Скругление",
    spacing: "Отступы",
    reset_theme: "Сбросить к Mellow Dark",
    language: "Язык",
    language_english: "English",
    language_russian: "Русский",
    cache: "Кэш",
    cache_breakdown: "SoundCloud: {sc} | YouTube: {yt} | Обложки: {covers} | Всего: {total}",
    mb_unit: "МБ",
    folders: "Папки",
    cookies: "Cookies",
    cookies_browser: "Cookies из браузера",
    cookies_file: "Файл cookies",

    error: "Ошибка",
    error_audio_stream_ended: "Аудио-поток завершён",
    error_no_new_audio: "В папке {folder} не найдено новых аудиофайлов",
    status_searching: "Ищу...",
    status_caching: "Скачиваю / кэширую...",
    status_done: "Готово",
    status_found: "Найдено {count}",
    status_empty_query: "Пустой поисковый запрос",
    status_ytdlp_missing: "yt-dlp не найден в PATH. Установите yt-dlp и перезапустите плеер.",
    status_youtube_cache_cleared: "Кэш YouTube очищен",
    status_cache_clear_failed: "Не удалось очистить кэш: {error}",
    status_cache_cleared: "Очищено: {files} файлов, освобождено {size}",
    status_track_removed_from_cache: "Трек удалён из кэша",
    status_track_not_cached: "Трека нет в кэше",
    status_stop_track_first: "Сначала остановите этот трек",
    status_added_to_queue: "Добавлено в очередь",
    playlist_name_required: "Введите название плейлиста",
    scanning_folders: "Сканирую сохранённые папки…",
    no_folder_selected: "Папка не выбрана — нажмите \"Добавить папку\"",
    empty_youtube_prompt: "Введите запрос и нажмите «Найти»",
    queue_empty: "Очередь пуста",
    playlists_empty: "Плейлистов пока нет — создайте первый",
    playlist_empty: "В плейлисте пока нет треков",
    playlist_dialog_empty: "Плейлистов пока нет — создайте новый.",
    already_added: "{name} (уже добавлен)",
    history_empty: "История пока пуста",
    history_count: "Последние прослушанные треки: {count}",
    dialog_add_to_playlist: "Добавить в плейлист",
    playlist_default_name: "Плейлист {number}",
    now_playing_none: "Ничего не играет",
    select_track_hint: "Выберите трек из списка",
    unknown_artist: "Неизвестный исполнитель",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_defaults_to_english_and_serializes() {
        assert_eq!(Language::default(), Language::En);
        let json = serde_json::to_string(&Language::Ru).unwrap();
        assert_eq!(json, "\"Ru\"");
        assert_eq!(serde_json::from_str::<Language>(&json).unwrap(), Language::Ru);
    }

    #[test]
    fn translations_are_populated() {
        for lang in [Language::En, Language::Ru] {
            let t = tr(lang);
            assert!(!t.tab_local.is_empty());
            assert!(!t.status_stop_track_first.is_empty());
            assert!(!t.clear_all_cache.is_empty());
            assert!(!t.language.is_empty());
        }
        assert_eq!(tr(Language::En).tab_local, "Local");
        assert_eq!(tr(Language::Ru).tab_local, "Локально");
        assert_eq!(tr(Language::En).status_stop_track_first, "Stop this track first");
        assert_eq!(tr(Language::Ru).status_stop_track_first, "Сначала остановите этот трек");
    }
}
