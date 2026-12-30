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
    pub tab_home: &'static str,
    pub tab_youtube: &'static str,
    pub tab_soundcloud: &'static str,
    pub tab_queue: &'static str,
    pub tab_playlists: &'static str,
    pub tab_history: &'static str,
    pub tab_settings: &'static str,

    // Подсказки поиска
    pub search_local: &'static str,
    pub search_home: &'static str,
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
    pub add_to_queue_button: &'static str,
    pub add_to_playlist: &'static str,
    pub add_to_playlist_button: &'static str,
    pub remove_from_cache: &'static str,
    pub remove_from_playlist: &'static str,
    pub cached_badge: &'static str,
    pub playlist_badge: &'static str,
    pub clear_all_cache: &'static str,
    pub clear_youtube_cache: &'static str,
    pub create_playlist: &'static str,
    pub back: &'static str,
    pub play_all: &'static str,
    pub save_to_library: &'static str,
    pub saved: &'static str,
    pub tracks_count: &'static str,
    pub save: &'static str,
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
    pub bottom_bar: &'static str,
    pub border_color: &'static str,
    pub border_width: &'static str,
    pub rounding: &'static str,
    pub window_rounding: &'static str,
    pub button_rounding: &'static str,
    pub spacing: &'static str,
    pub item_spacing: &'static str,
    pub reset_theme: &'static str,
    pub theme_editor: &'static str,
    pub save_as_theme: &'static str,
    pub custom_themes: &'static str,
    pub theme_name_placeholder: &'static str,
    pub no_custom_themes: &'static str,
    pub copy_json: &'static str,
    pub import_json: &'static str,
    pub import_json_placeholder: &'static str,
    pub theme_name_required: &'static str,
    pub theme_saved: &'static str,
    pub theme_deleted: &'static str,
    pub theme_json_copied: &'static str,
    pub theme_imported: &'static str,
    pub theme_import_failed: &'static str,
    pub language: &'static str,
    pub language_english: &'static str,
    pub language_russian: &'static str,
    pub media_keys: &'static str,
    pub cache: &'static str,
    pub cache_breakdown: &'static str,
    pub mb_unit: &'static str,
    pub folders: &'static str,
    pub cookies: &'static str,
    pub cookies_browser: &'static str,
    pub cookies_file: &'static str,
    pub cookies_mode_off: &'static str,
    pub cookies_mode_file: &'static str,
    pub cookies_mode_browser: &'static str,
    pub cookies_file_missing: &'static str,
    pub cookies_hint: &'static str,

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
    pub new_playlist_name_placeholder: &'static str,
    pub add: &'static str,
    pub added: &'static str,
    pub close: &'static str,
    pub details: &'static str,
    pub already_added: &'static str,
    pub history_empty: &'static str,
    pub history_count: &'static str,
    pub dialog_add_to_playlist: &'static str,
    pub playlist_default_name: &'static str,
    pub now_playing_none: &'static str,
    pub select_track_hint: &'static str,
    pub unknown_artist: &'static str,
    /// Показывает количество популярных треков артиста.
    pub popular: &'static str,
    /// Показывает количество треков в библиотеке.
    pub in_library: &'static str,
    /// Индикатор загрузки онлайн-треков.
    pub loading_online_tracks: &'static str,
    /// Текст при ошибке загрузки онлайн-треков с кнопкой Retry.
    pub retry: &'static str,
    /// Текст когда онлайн-треков нет.
    pub no_online_tracks: &'static str,
    /// Ошибка загрузки онлайн-треков артиста.
    pub online_load_failed: &'static str,
    /// Заголовок экрана Now Playing.
    pub now_playing: &'static str,
    /// Тумблер и заголовок колонки текста песни.
    pub lyrics: &'static str,
    /// Индикатор загрузки текста песни.
    pub lyrics_loading: &'static str,
    /// Текст не найден.
    pub no_lyrics_found: &'static str,
    /// Кнопка копирования.
    pub copy: &'static str,
    /// Текст скопирован.
    pub lyrics_copied: &'static str,
    /// Без звука.
    pub mute: &'static str,
    /// Громкость.
    pub volume: &'static str,
    /// Категория поиска «Все».
    pub all: &'static str,
    /// Категория поиска «Треки».
    pub tracks: &'static str,
    /// Категория поиска «Исполнители».
    pub artists: &'static str,
    /// Категория поиска «Плейлисты».
    pub playlists: &'static str,
    /// Фильтр источника «Библиотека».
    pub library: &'static str,
    /// Заголовок страницы артиста.
    pub artist: &'static str,
    /// Ничего не найдено.
    pub nothing_found: &'static str,
    /// Кнопка обновления рекомендаций/поиска.
    pub refresh: &'static str,
    /// Заголовок рекомендаций на Home.
    pub recommendations: &'static str,
    /// Полка недавних прослушиваний на Home.
    pub listen_again: &'static str,
    /// Полка давно не проигрывавшихся треков на Home.
    pub long_time_no_see: &'static str,
    /// Полка публичных плейлистов сообщества на Home.
    pub community_playlists: &'static str,
    /// Текст, когда плейлисты сообщества не найдены.
    pub no_community_playlists: &'static str,
    /// Кнопка очистки строки поиска.
    pub clear_search: &'static str,
    /// Секция настроек «Внешний вид».
    pub appearance: &'static str,
    /// Секция настроек «Боковая панель».
    pub sidebar: &'static str,
    /// Секция настроек «Аудио / Поведение».
    pub audio_behavior: &'static str,
    /// Фильтр длительности «Любая».
    pub duration_any: &'static str,
    /// Фильтр длительности «< 5 min».
    pub duration_short: &'static str,
    /// Фильтр длительности «5–20 min».
    pub duration_medium: &'static str,
    /// Фильтр длительности «> 20 min».
    pub duration_long: &'static str,
    /// Фильтр «Только кэш».
    pub cached_only: &'static str,
    /// Подпись сортировки.
    pub sort_by: &'static str,
    /// Сортировка по релевантности.
    pub sort_relevance: &'static str,
    /// Сортировка по длительности (по возрастанию).
    pub sort_duration_asc: &'static str,
    /// Сортировка по длительности (по убыванию).
    pub sort_duration_desc: &'static str,
    /// Сортировка по названию (A–Z).
    pub sort_title_az: &'static str,
    /// Сортировка по артисту (A–Z).
    pub sort_artist_az: &'static str,
    /// Счётчик найденных треков.
    pub results_count: &'static str,
    /// Кнопка сброса фильтров поиска.
    pub clear_filters: &'static str,
    /// Заголовок недавних запросов.
    pub recent_searches: &'static str,
    /// Секция настроек «Анимации».
    pub animations: &'static str,
    /// Режим анимаций «Вкл».
    pub animations_on: &'static str,
    /// Режим анимаций «Уменьшенные».
    pub animations_reduced: &'static str,
    /// Режим анимаций «Выкл».
    pub animations_off: &'static str,
    /// Скорость анимаций.
    pub animation_speed: &'static str,
    /// Кнопка «Лайк».
    pub like: &'static str,
    /// Кнопка «Копировать URL».
    pub copy_url: &'static str,
    /// Кнопка «Открыть источник».
    pub open_source: &'static str,
    /// Плейсхолдер зоны будущего спектр-анализатора.
    pub spectrum_placeholder: &'static str,
    /// Подпись «URL скопирован».
    pub url_copied: &'static str,
    /// Настройка масштаба интерфейса.
    pub ui_scale: &'static str,
    /// Кнопка разворачивания Now Playing.
    pub expand: &'static str,
    /// Системный плейлист «Liked».
    pub liked_playlist: &'static str,
    /// Системный плейлист «Cached».
    pub cached_playlist: &'static str,
    /// Настройка видимости плейлиста «Liked».
    pub show_liked_playlist: &'static str,
    /// Настройка видимости плейлиста «Cached».
    pub show_cached_playlist: &'static str,
    /// Пункт «Скрыть» для системного плейлиста.
    pub hide: &'static str,
    /// Кнопка/настройка скрытия левого сайдбара.
    pub collapse_sidebar: &'static str,
    /// Кнопка показа левого сайдбара.
    pub expand_sidebar: &'static str,
}

pub fn tr(lang: Language) -> &'static Strings {
    lang.tr()
}

static EN: Strings = Strings {
    tab_local: "Local",
    tab_home: "Home",
    tab_youtube: "YouTube",
    tab_soundcloud: "SoundCloud",
    tab_queue: "Queue",
    tab_playlists: "Playlists",
    tab_history: "History",
    tab_settings: "Settings",

    search_local: "Search local library…",
    search_home: "Search local, SoundCloud, YouTube…",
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
    add_to_queue_button: "+ Queue",
    add_to_playlist: "Add to playlist",
    add_to_playlist_button: "+ Add to playlist",
    remove_from_cache: "Remove from cache",
    remove_from_playlist: "Remove from playlist",
    cached_badge: "× cache",
    playlist_badge: "Playlist",
    clear_all_cache: "Clear all cache",
    clear_youtube_cache: "Clear YouTube cache",
    create_playlist: "Create playlist",
    back: "← Back",
    play_all: "Play All",
    save_to_library: "Save to library",
    saved: "Saved",
    tracks_count: "{count} tracks",
    save: "Save",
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
    bottom_bar: "Bottom bar",
    border_color: "Border color",
    border_width: "Border width",
    rounding: "Rounding",
    window_rounding: "Window rounding",
    button_rounding: "Button rounding",
    spacing: "Spacing",
    item_spacing: "Item spacing",
    reset_theme: "Reset to Mellow Dark",
    theme_editor: "Theme Editor",
    save_as_theme: "Save as Theme",
    custom_themes: "Custom Themes",
    theme_name_placeholder: "Theme name…",
    no_custom_themes: "No custom themes yet",
    copy_json: "Copy JSON",
    import_json: "Import JSON",
    import_json_placeholder: "Paste theme JSON here…",
    theme_name_required: "Enter a theme name",
    theme_saved: "Theme saved",
    theme_deleted: "Theme deleted",
    theme_json_copied: "Theme JSON copied",
    theme_imported: "Theme imported: {name}",
    theme_import_failed: "Invalid theme JSON: {error}",
    language: "Language",
    language_english: "English",
    language_russian: "Русский",
    media_keys: "Media keys (MPRIS)",
    cache: "Cache",
    cache_breakdown: "SoundCloud: {sc} | YouTube: {yt} | Covers: {covers} | Total: {total}",
    mb_unit: "MB",
    folders: "Folders",
    cookies: "Cookies",
    cookies_browser: "Cookies from browser",
    cookies_file: "Cookies file",
    cookies_mode_off: "Off",
    cookies_mode_file: "File",
    cookies_mode_browser: "Browser",
    cookies_file_missing: "File not found",
    cookies_hint: "Use a separate or incognito account and keep yt-dlp up to date.",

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
    new_playlist_name_placeholder: "New playlist name...",
    add: "Add",
    added: "Added",
    close: "Close",
    details: "Details",
    already_added: "{name} (already added)",
    history_empty: "History is empty",
    history_count: "Recently played: {count}",
    dialog_add_to_playlist: "Add to playlist",
    playlist_default_name: "Playlist {number}",
    now_playing_none: "Nothing playing",
    select_track_hint: "Select a track from the list",
    unknown_artist: "Unknown artist",
    popular: "Popular",
    in_library: "In library",
    loading_online_tracks: "Loading online tracks…",
    retry: "Retry",
    no_online_tracks: "No online tracks",
    online_load_failed: "Failed to load online tracks",
    now_playing: "Now Playing",
    lyrics: "Lyrics",
    lyrics_loading: "Loading lyrics…",
    no_lyrics_found: "No lyrics found",
    copy: "Copy",
    lyrics_copied: "Lyrics copied",
    mute: "Mute",
    volume: "Volume",
    all: "All",
    tracks: "Tracks",
    artists: "Artists",
    playlists: "Playlists",
    library: "Library",
    artist: "Artist",
    nothing_found: "Nothing found",
    refresh: "Refresh",
    recommendations: "Recommended",
    listen_again: "Listen Again",
    long_time_no_see: "Long Time No See",
    community_playlists: "Community Playlists",
    no_community_playlists: "No community playlists",
    clear_search: "Clear",
    appearance: "Appearance",
    sidebar: "Sidebar",
    audio_behavior: "Audio / Behavior",
    duration_any: "Any",
    duration_short: "< 5 min",
    duration_medium: "5–20 min",
    duration_long: "> 20 min",
    cached_only: "Cached only",
    sort_by: "Sort",
    sort_relevance: "Relevance",
    sort_duration_asc: "Duration (asc)",
    sort_duration_desc: "Duration (desc)",
    sort_title_az: "Title (A–Z)",
    sort_artist_az: "Artist (A–Z)",
    results_count: "{count} results",
    clear_filters: "Clear",
    recent_searches: "Recent searches",
    animations: "Animations",
    animations_on: "On",
    animations_reduced: "Reduced",
    animations_off: "Off",
    animation_speed: "Speed",
    like: "Like",
    copy_url: "Copy URL",
    open_source: "Open source",
    spectrum_placeholder: "Spectrum",
    url_copied: "URL copied",
    ui_scale: "UI scale",
    expand: "Expand",
    liked_playlist: "Liked",
    cached_playlist: "Cached",
    show_liked_playlist: "Show \"Liked\" playlist",
    show_cached_playlist: "Show \"Cached\" playlist",
    hide: "Hide",
    collapse_sidebar: "Hide sidebar",
    expand_sidebar: "Show sidebar",
};

static RU: Strings = Strings {
    tab_local: "Локально",
    tab_home: "Главная",
    tab_youtube: "YouTube",
    tab_soundcloud: "SoundCloud",
    tab_queue: "Очередь",
    tab_playlists: "Плейлисты",
    tab_history: "История",
    tab_settings: "Настройки",

    search_local: "Поиск в библиотеке…",
    search_home: "Поиск: локально, SoundCloud, YouTube…",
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
    add_to_queue_button: "+ В очередь",
    add_to_playlist: "В плейлист",
    add_to_playlist_button: "+ В плейлист",
    remove_from_cache: "Удалить из кэша",
    remove_from_playlist: "Удалить из плейлиста",
    cached_badge: "× кэш",
    playlist_badge: "Плейлист",
    clear_all_cache: "Очистить весь кэш",
    clear_youtube_cache: "Очистить кэш YouTube",
    create_playlist: "Создать плейлист",
    back: "← Назад",
    play_all: "Играть всё",
    save_to_library: "Сохранить в библиотеку",
    saved: "Сохранено",
    tracks_count: "{count} треков",
    save: "Сохранить",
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
    bottom_bar: "Нижняя панель",
    border_color: "Цвет обводки",
    border_width: "Толщина обводки",
    rounding: "Скругление",
    window_rounding: "Скругление окон",
    button_rounding: "Скругление кнопок",
    spacing: "Отступы",
    item_spacing: "Отступы между элементами",
    reset_theme: "Сбросить к Mellow Dark",
    theme_editor: "Редактор темы",
    save_as_theme: "Сохранить как тему",
    custom_themes: "Пользовательские темы",
    theme_name_placeholder: "Название темы…",
    no_custom_themes: "Пользовательских тем пока нет",
    copy_json: "Копировать JSON",
    import_json: "Импортировать JSON",
    import_json_placeholder: "Вставьте JSON темы сюда…",
    theme_name_required: "Введите название темы",
    theme_saved: "Тема сохранена",
    theme_deleted: "Тема удалена",
    theme_json_copied: "JSON темы скопирован",
    theme_imported: "Тема импортирована: {name}",
    theme_import_failed: "Некорректный JSON темы: {error}",
    language: "Язык",
    language_english: "English",
    language_russian: "Русский",
    media_keys: "Медиа-кнопки (MPRIS)",
    cache: "Кэш",
    cache_breakdown: "SoundCloud: {sc} | YouTube: {yt} | Обложки: {covers} | Всего: {total}",
    mb_unit: "МБ",
    folders: "Папки",
    cookies: "Cookies",
    cookies_browser: "Cookies из браузера",
    cookies_file: "Файл cookies",
    cookies_mode_off: "Выкл",
    cookies_mode_file: "Файл",
    cookies_mode_browser: "Браузер",
    cookies_file_missing: "Файл не найден",
    cookies_hint: "Используйте отдельный или инкогнито-аккаунт и обновляйте yt-dlp.",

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
    new_playlist_name_placeholder: "Название нового плейлиста...",
    add: "Добавить",
    added: "Добавлено",
    close: "Закрыть",
    details: "Подробности",
    already_added: "{name} (уже добавлен)",
    history_empty: "История пока пуста",
    history_count: "Последние прослушанные треки: {count}",
    dialog_add_to_playlist: "Добавить в плейлист",
    playlist_default_name: "Плейлист {number}",
    now_playing_none: "Ничего не играет",
    select_track_hint: "Выберите трек из списка",
    unknown_artist: "Неизвестный исполнитель",
    popular: "Популярное",
    in_library: "В библиотеке",
    loading_online_tracks: "Загрузка онлайн-треков…",
    retry: "Попробовать снова",
    no_online_tracks: "Онлайн-треков нет",
    online_load_failed: "Не удалось загрузить онлайн-треки",
    now_playing: "Сейчас играет",
    lyrics: "Текст",
    lyrics_loading: "Загружаю текст…",
    no_lyrics_found: "Текст песни не найден",
    copy: "Копировать",
    lyrics_copied: "Текст скопирован",
    mute: "Без звука",
    volume: "Громкость",
    all: "Все",
    tracks: "Треки",
    artists: "Исполнители",
    playlists: "Плейлисты",
    library: "Библиотека",
    artist: "Исполнитель",
    nothing_found: "Ничего не найдено",
    refresh: "Обновить",
    recommendations: "Рекомендации",
    listen_again: "Послушать снова",
    long_time_no_see: "Давно не слушали",
    community_playlists: "Плейлисты сообщества",
    no_community_playlists: "Плейлисты сообщества не найдены",
    clear_search: "Очистить",
    appearance: "Внешний вид",
    sidebar: "Боковая панель",
    audio_behavior: "Аудио / Поведение",
    duration_any: "Любая",
    duration_short: "< 5 мин",
    duration_medium: "5–20 мин",
    duration_long: "> 20 мин",
    cached_only: "Только кэш",
    sort_by: "Сортировка",
    sort_relevance: "По релевантности",
    sort_duration_asc: "Длительность (возр.)",
    sort_duration_desc: "Длительность (убыв.)",
    sort_title_az: "Название (А–Я)",
    sort_artist_az: "Исполнитель (А–Я)",
    results_count: "{count} результатов",
    clear_filters: "Сбросить",
    recent_searches: "Недавние запросы",
    animations: "Анимации",
    animations_on: "Вкл",
    animations_reduced: "Уменьшенные",
    animations_off: "Выкл",
    animation_speed: "Скорость",
    like: "В избранное",
    copy_url: "Копировать URL",
    open_source: "Открыть источник",
    spectrum_placeholder: "Спектр",
    url_copied: "URL скопирован",
    ui_scale: "Масштаб интерфейса",
    expand: "Развернуть",
    liked_playlist: "Избранное",
    cached_playlist: "Кэш",
    show_liked_playlist: "Показывать «Избранное»",
    show_cached_playlist: "Показывать «Кэш»",
    hide: "Скрыть",
    collapse_sidebar: "Скрыть сайдбар",
    expand_sidebar: "Показать сайдбар",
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
            assert!(!t.save_to_library.is_empty());
            assert!(!t.saved.is_empty());
            assert!(!t.language.is_empty());
        }
        assert_eq!(tr(Language::En).tab_local, "Local");
        assert_eq!(tr(Language::Ru).tab_local, "Локально");
        assert_eq!(tr(Language::En).status_stop_track_first, "Stop this track first");
        assert_eq!(tr(Language::Ru).status_stop_track_first, "Сначала остановите этот трек");
        assert_eq!(tr(Language::En).back, "← Back");
        assert_eq!(tr(Language::Ru).back, "← Назад");
        assert_eq!(tr(Language::En).play_all, "Play All");
        assert_eq!(tr(Language::Ru).play_all, "Играть всё");
        assert_eq!(tr(Language::En).tracks_count, "{count} tracks");
        assert_eq!(tr(Language::Ru).tracks_count, "{count} треков");
        assert_eq!(tr(Language::En).theme_editor, "Theme Editor");
        assert_eq!(tr(Language::Ru).theme_editor, "Редактор темы");
        assert_eq!(tr(Language::En).save_as_theme, "Save as Theme");
        assert_eq!(tr(Language::Ru).save_as_theme, "Сохранить как тему");
        assert_eq!(tr(Language::En).custom_themes, "Custom Themes");
        assert_eq!(tr(Language::Ru).custom_themes, "Пользовательские темы");
        assert_eq!(tr(Language::En).bottom_bar, "Bottom bar");
        assert_eq!(tr(Language::Ru).bottom_bar, "Нижняя панель");
        assert_eq!(tr(Language::En).border_color, "Border color");
        assert_eq!(tr(Language::Ru).border_color, "Цвет обводки");
        assert_eq!(tr(Language::En).border_width, "Border width");
        assert_eq!(tr(Language::Ru).border_width, "Толщина обводки");
        assert_eq!(tr(Language::En).window_rounding, "Window rounding");
        assert_eq!(tr(Language::Ru).window_rounding, "Скругление окон");
        assert_eq!(tr(Language::En).button_rounding, "Button rounding");
        assert_eq!(tr(Language::Ru).button_rounding, "Скругление кнопок");
        assert_eq!(tr(Language::En).item_spacing, "Item spacing");
        assert_eq!(tr(Language::Ru).item_spacing, "Отступы между элементами");
        assert_eq!(tr(Language::En).added, "Added");
        assert_eq!(tr(Language::Ru).added, "Добавлено");
        assert_eq!(tr(Language::En).media_keys, "Media keys (MPRIS)");
        assert_eq!(tr(Language::Ru).media_keys, "Медиа-кнопки (MPRIS)");
        assert_eq!(tr(Language::En).now_playing, "Now Playing");
        assert_eq!(tr(Language::Ru).now_playing, "Сейчас играет");
        assert_eq!(tr(Language::En).lyrics, "Lyrics");
        assert_eq!(tr(Language::Ru).lyrics, "Текст");
        assert_eq!(tr(Language::En).all, "All");
        assert_eq!(tr(Language::Ru).all, "Все");
        assert_eq!(tr(Language::En).tracks, "Tracks");
        assert_eq!(tr(Language::Ru).tracks, "Треки");
        assert_eq!(tr(Language::En).artists, "Artists");
        assert_eq!(tr(Language::Ru).artists, "Исполнители");
        for lang in [Language::En, Language::Ru] {
            let t = tr(lang);
            assert!(!t.lyrics_loading.is_empty());
            assert!(!t.no_lyrics_found.is_empty());
            assert!(!t.copy.is_empty());
            assert!(!t.lyrics_copied.is_empty());
            assert!(!t.mute.is_empty());
            assert!(!t.volume.is_empty());
            assert!(!t.library.is_empty());
            assert!(!t.artist.is_empty());
            assert!(!t.nothing_found.is_empty());
            assert!(!t.online_load_failed.is_empty());
            assert!(!t.tab_home.is_empty());
            assert!(!t.playlist_badge.is_empty());
            assert!(!t.search_home.is_empty());
            assert!(!t.refresh.is_empty());
            assert!(!t.recommendations.is_empty());
            assert!(!t.listen_again.is_empty());
            assert!(!t.long_time_no_see.is_empty());
            assert!(!t.community_playlists.is_empty());
            assert!(!t.no_community_playlists.is_empty());
            assert!(!t.clear_search.is_empty());
            assert!(!t.appearance.is_empty());
            assert!(!t.sidebar.is_empty());
            assert!(!t.audio_behavior.is_empty());
            assert!(!t.cookies_mode_off.is_empty());
            assert!(!t.cookies_mode_file.is_empty());
            assert!(!t.cookies_mode_browser.is_empty());
            assert!(!t.cookies_file_missing.is_empty());
            assert!(!t.cookies_hint.is_empty());
        }
    }
}
