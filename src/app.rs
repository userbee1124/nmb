use std::collections::{hash_map::DefaultHasher, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Button, Color32, ColorImage, CursorIcon, FontId, Frame, Label, Layout, Margin,
    RichText, Rounding, ScrollArea, Sense, Stroke, TextEdit, TextureHandle, TextureOptions,
};
use lofty::prelude::*;
use walkdir::WalkDir;

use crate::audio::{
    spawn_audio_engine, AudioCommand, AudioEngine, AudioEvent, AudioStatus, SpectrumData,
    SPECTRUM_BARS,
};
use crate::cache;
use crate::config::{
    AnimationsMode, AppConfig, HomeSourceFilter, YoutubeCookiesMode, MAX_SEARCH_HISTORY,
    UI_SCALE_OPTIONS,
};
use crate::covers;
use crate::db;
use crate::i18n::{self, Language};
use crate::lyrics;
use crate::media_keys::{self, MediaCommand, MediaControlsManager, PlaybackState};
use crate::models::{
    format_time, CommunityPlaylist, PlaylistSource, PlayerState, Tab, Track, TrackSource,
};
use crate::soundcloud;
use crate::storage::{self, Playlist};
use crate::theme::Theme;
use crate::youtube;

/// Максимум текстур обложек в LRU/FIFO-кэше (списки, карточки, аватары).
const MAX_ART_TEXTURES: usize = 160;
/// Максимум новых запросов обложек, ставящихся в очередь за один кадр.
const MAX_ART_REQUESTS_PER_FRAME: usize = 8;
/// Максимум закэшированных онлайн-профилей артистов.
const MAX_ARTIST_ONLINE_CACHE: usize = 24;
/// Максимум закэшированных текстов песен.
const MAX_LYRICS_CACHE: usize = 64;
/// Максимум результатов одного онлайн-поиска.
const MAX_SEARCH_RESULTS: usize = 75;
/// Максимум онлайн-плейлистов в объединённом поиске.
const SEARCH_PLAYLIST_FETCH_LIMIT: usize = 12;
/// Максимум треков в одной горизонтальной полке Home.
const HOME_SHELF_LIMIT: usize = 16;
/// Порог «давно не слушали» для полки Long Time No See (7 дней).
const HOME_SHELF_LONG_AGO_SECS: i64 = 7 * 24 * 60 * 60;
const HOME_SHELF_CARD_W: f32 = 132.0;
const HOME_SHELF_CARD_H: f32 = 176.0;
const HOME_SHELF_COVER: f32 = 116.0;
/// Fallback-запрос и лимиты полки Community Playlists.
const COMMUNITY_FALLBACK_QUERY: &str = "popular music playlists";
const COMMUNITY_FETCH_LIMIT: usize = 12;
const COMMUNITY_SHELF_LIMIT: usize = 12;
const COMMUNITY_PLAYLIST_TRACK_LIMIT: usize = 100;
/// Максимум записей в LRU-кэше онлайн-результатов поиска.
const SEARCH_CACHE_LIMIT: usize = 32;
/// TTL кэша онлайн-результатов поиска (fallback без SQLite).
const SEARCH_CACHE_TTL: Duration = Duration::from_secs(12 * 60);
const SEARCH_SOURCE_SC: u8 = 1;
const SEARCH_SOURCE_YT: u8 = 2;

#[derive(Default)]
struct SearchOnlineCache {
    entries: HashMap<(u8, String), (Instant, Vec<Track>)>,
    order: VecDeque<(u8, String)>,
}

impl SearchOnlineCache {
    fn get(&mut self, source: u8, query: &str, now: Instant) -> Option<Vec<Track>> {
        let key = (source, normalize_search_query(query));
        let fresh = match self.entries.get(&key) {
            Some((fetched_at, tracks))
                if now.saturating_duration_since(*fetched_at) <= SEARCH_CACHE_TTL =>
            {
                Some(tracks.clone())
            }
            _ => None,
        };
        self.order.retain(|item| item != &key);
        if fresh.is_some() {
            self.order.push_back(key);
        } else {
            self.entries.remove(&key);
        }
        fresh
    }

    fn put(&mut self, source: u8, query: &str, tracks: Vec<Track>, now: Instant) {
        let key = (source, normalize_search_query(query));
        self.order.retain(|item| item != &key);
        self.order.push_back(key.clone());
        self.entries.insert(key, (now, tracks));
        while self.entries.len() > SEARCH_CACHE_LIMIT {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&old);
        }
    }
}

/// Список треков, из которого пользователь запустил воспроизведение.
#[derive(Clone, Copy)]
enum TrackList {
    Local,
    Youtube,
    YoutubeRelated,
    SoundCloud,
    Artist,
    Queue,
    Playlist,
    History,
}

/// Категория поиска в библиотеке.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SearchCategory {
    #[default]
    All,
    Tracks,
    Artists,
    Playlists,
}

/// Фильтр длительности в объединённом поиске.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SearchDurationFilter {
    #[default]
    Any,
    Short,
    Medium,
    Long,
}

/// Сортировка результатов объединённого поиска.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SearchSort {
    #[default]
    Relevance,
    DurationAsc,
    DurationDesc,
    TitleAz,
    ArtistAz,
}

/// Фильтр типа элементов в объединённом поиске.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum HomeSearchFilter {
    #[default]
    All,
    Tracks,
    Playlists,
}

/// Плейлист в объединённой выдаче поиска.
#[derive(Clone, Debug)]
enum SearchPlaylist {
    Community(CommunityPlaylist),
    Local {
        id: String,
        name: String,
        track_count: usize,
        cover_track: Option<Track>,
    },
}

/// Элемент объединённой выдачи поиска.
#[derive(Clone, Debug)]
enum SearchItem {
    Track(Track),
    Playlist(SearchPlaylist),
}

const SYSTEM_LIKED_PLAYLIST_ID: &str = "system:liked";
const SYSTEM_CACHED_PLAYLIST_ID: &str = "system:cached";

#[derive(Clone, Copy)]
enum PlaylistGridItem {
    System(SystemPlaylist),
    User(usize),
}

/// Виртуальный автоматический плейлист.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SystemPlaylist {
    Liked,
    Cached,
}

impl SystemPlaylist {
    fn all() -> [Self; 2] {
        [Self::Liked, Self::Cached]
    }

    fn id(self) -> &'static str {
        match self {
            Self::Liked => SYSTEM_LIKED_PLAYLIST_ID,
            Self::Cached => SYSTEM_CACHED_PLAYLIST_ID,
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        match id {
            SYSTEM_LIKED_PLAYLIST_ID => Some(Self::Liked),
            SYSTEM_CACHED_PLAYLIST_ID => Some(Self::Cached),
            _ => None,
        }
    }

    fn title(self, t: &i18n::Strings) -> &'static str {
        match self {
            Self::Liked => t.liked_playlist,
            Self::Cached => t.cached_playlist,
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Liked => "♥",
            Self::Cached => "⇩",
        }
    }

    fn visible(self, config: &AppConfig) -> bool {
        match self {
            Self::Liked => config.show_liked_playlist,
            Self::Cached => config.show_cached_playlist,
        }
    }
}

#[derive(Clone, Copy)]
struct UiAnimSettings {
    mode: AnimationsMode,
    speed: f32,
}

fn ui_anim_settings_id() -> egui::Id {
    egui::Id::new("nmb_ui_anim_settings")
}

fn apply_ui_animations(ctx: &egui::Context, mode: AnimationsMode, speed: f32) {
    let speed = if speed.is_finite() {
        speed.clamp(0.5, 2.5)
    } else {
        1.0
    };
    ctx.data_mut(|data| {
        data.insert_temp(ui_anim_settings_id(), UiAnimSettings { mode, speed });
    });
    let animation_time = match mode {
        AnimationsMode::On => 0.10 / speed,
        AnimationsMode::Reduced => 0.05 / speed,
        AnimationsMode::Off => 0.0,
    };
    ctx.style_mut(|style| style.animation_time = animation_time);
}

fn ui_anim_settings(ctx: &egui::Context) -> UiAnimSettings {
    ctx.data(|data| data.get_temp::<UiAnimSettings>(ui_anim_settings_id()))
        .unwrap_or(UiAnimSettings {
            mode: AnimationsMode::On,
            speed: 1.0,
        })
}

fn animations_off(ctx: &egui::Context) -> bool {
    ui_anim_settings(ctx).mode == AnimationsMode::Off
}

fn anim_duration(ctx: &egui::Context, base: f32) -> f32 {
    let settings = ui_anim_settings(ctx);
    match settings.mode {
        AnimationsMode::On => base / settings.speed,
        AnimationsMode::Reduced => base * 0.55 / settings.speed,
        AnimationsMode::Off => 0.0,
    }
}

/// Плавный 0..1 переход с учётом настройки анимаций (Off — мгновенно).
fn anim_bool(ctx: &egui::Context, id: egui::Id, value: bool) -> f32 {
    if animations_off(ctx) {
        return if value { 1.0 } else { 0.0 };
    }
    let animated = ctx.animate_bool_with_time(
        id.with("nmb_anim"),
        value,
        anim_duration(ctx, 0.16),
    );
    if animated > 0.001 && animated < 0.999 {
        ctx.request_repaint();
    }
    animated
}

fn anim_value(ctx: &egui::Context, id: egui::Id, value: f32, base: f32) -> f32 {
    if animations_off(ctx) {
        return value;
    }
    let animated = ctx.animate_value_with_time(
        id.with("nmb_anim_val"),
        value,
        anim_duration(ctx, base),
    );
    if (animated - value).abs() > 0.01 {
        ctx.request_repaint();
    }
    animated
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_srgba_unmultiplied();
    let [br, bg, bb, ba] = b.to_srgba_unmultiplied();
    let lerp = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        lerp(ar, br),
        lerp(ag, bg),
        lerp(ab, bb),
        lerp(aa, ba),
    )
}

/// Нормализованная запись локального поискового индекса.
struct LocalSearchEntry {
    track: Track,
    title_lower: String,
    artist_lower: String,
    album_lower: String,
    path_lower: String,
}

/// Фильтр источника онлайн-треков на странице артиста.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum ArtistSourceFilter {
    #[default]
    All,
    Library,
    SoundCloud,
    YouTube,
}

/// Действия, выбранные пользователем в строке трека.
#[derive(Default)]
struct RowActions {
    play: Option<usize>,
    queue: Option<usize>,
    add_to_playlist: Option<usize>,
    remove_from_cache: Option<usize>,
    like: Option<usize>,
    artist: Option<String>,
    move_up: Option<usize>,
    move_down: Option<usize>,
    remove: Option<usize>,
    reorder: Option<(usize, usize)>,
}

/// Флаги отрисовки единой строки трека.
#[derive(Clone, Copy, Default)]
struct TrackRowFlags {
    show_cover: bool,
    allow_drag: bool,
    show_cache_action: bool,
    show_reorder_buttons: bool,
    show_source_badge: bool,
}

#[derive(Clone, Copy)]
enum HomeListKind {
    SoundCloudRecs,
    YouTubeRecs,
    Search,
    ListenAgain,
    LongTimeNoSee,
}

/// Данные онлайн-треков артиста из SoundCloud и YouTube.
#[derive(Clone)]
pub struct ArtistOnlineTrack {
    pub track: Track,
    pub plays: Option<u64>,
}

/// Сводные данные онлайн-треков артиста с двух источников.
#[derive(Clone)]
pub struct ArtistOnlineData {
    pub soundcloud: Vec<ArtistOnlineTrack>,
    pub youtube: Vec<ArtistOnlineTrack>,
}

/// Разделяемое с фоновым вотчером состояние для автоперехода треков.
struct PlaybackShared {
    signature: u64,
    /// Счётчик явных действий пользователя (play/stop/skip/pause/resume).
    /// Позволяет вотчеру не выполнять двойное переключение.
    user_seq: u64,
    /// Вотчер уже переключил трек, но UI ещё не применил событие.
    awaiting_app_apply: bool,
    repeat_one: bool,
    shuffle: bool,
    queue: Vec<Track>,
    fallback_tracks: Vec<Track>,
    playlist: Vec<Track>,
    current_index: Option<usize>,
    cookies_browser: Option<String>,
    cookies_file: Option<PathBuf>,
    player_client_fallback: bool,
    youtube_cache_dir: PathBuf,
    soundcloud_cache_root: PathBuf,
    max_cache_bytes: u64,
}

impl Default for PlaybackShared {
    fn default() -> Self {
        Self {
            signature: 0,
            user_seq: 0,
            awaiting_app_apply: false,
            repeat_one: false,
            shuffle: false,
            queue: Vec::new(),
            fallback_tracks: Vec::new(),
            playlist: Vec::new(),
            current_index: None,
            cookies_browser: None,
            cookies_file: None,
            player_client_fallback: false,
            youtube_cache_dir: PathBuf::new(),
            soundcloud_cache_root: PathBuf::new(),
            max_cache_bytes: 0,
        }
    }
}

/// События фонового автоперехода, которые надо отразить в состоянии UI.
enum AutoAdvanceEvent {
    Started {
        generation: u64,
        playlist: Vec<Track>,
        index: usize,
        audio_path: PathBuf,
    },
    Error {
        generation: u64,
        message: String,
    },
}

/// Приложение плеера: хранит тему, состояние плеера и строку поиска.
#[allow(dead_code)]
pub struct MusicApp {
    theme: Theme,
    player: PlayerState,
    /// Запомненная громкость для переключения Mute.
    muted_volume: f32,
    /// Включён ли краткий perf-лог (переменная окружения `NMB_DEBUG_PERF`).
    debug_perf: bool,
    /// Поисковый запрос вкладки «Библиотека».
    search_query: String,
    /// Категория поиска в библиотеке (All/Tracks/Artists/Playlists).
    search_category: SearchCategory,
    /// Поисковый запрос вкладки «Очередь».
    queue_query: String,
    /// Статус операций с очередью (например, удаление трека из кэша).
    queue_status: Option<String>,
    /// Локальные треки библиотеки — отображаются только на вкладке «Библиотека».
    local_tracks: Vec<Track>,
    /// Очередь воспроизведения — отображается только на вкладке «Очередь».
    queue: Vec<Track>,
    /// Вкладка, поле ввода которой сейчас редактируется (сбрасывается при переходе).
    active_input_tab: Option<Tab>,
    /// Аудио-движок, работающий в отдельном потоке.
    audio: AudioEngine,
    /// Актуальная позиция/статус аудио-потока (для прогресса без спама событий).
    audio_status: Arc<AudioStatus>,
    /// Снимок FFT-полос спектра из фонового анализатора.
    spectrum_data: Arc<SpectrumData>,
    spectrum_targets: Vec<f32>,
    spectrum_bars: Vec<f32>,
    spectrum_peaks: Vec<f32>,
    spectrum_last_tick: Instant,
    /// Последняя ошибка аудио/сканирования для отображения в баннере.
    error: Option<String>,
    /// Есть ли активный поток в аудио-движке для текущего трека.
    started: bool,
    /// Путь к файлу, который сейчас воспроизводит аудио-движок (для защиты от удаления).
    current_audio_path: Option<PathBuf>,
    /// Текущая обложка для нижней панели плеера.
    current_cover: Option<TextureHandle>,
    /// Ключ трека/URL, для которого запрошена текущая обложка.
    cover_track_key: Option<String>,
    cover_request_id: u64,
    is_loading_cover: bool,
    cover_tx: Sender<(u64, Option<ColorImage>)>,
    cover_rx: Receiver<(u64, Option<ColorImage>)>,
    /// Кэш текстур обложек для списков/артиста: ключ (трек + размер) -> текстура.
    art_cache: HashMap<String, Option<TextureHandle>>,
    /// Порядок вставки ключей для ограничения размера `art_cache`.
    art_cache_lru: VecDeque<String>,
    /// Ключи обложек, уже поставленных в очередь фоновой загрузки.
    art_pending: HashSet<String>,
    /// Сколько новых запросов обложек уже поставлено в очередь в этом кадре.
    art_requests_this_frame: usize,
    /// Очередь запросов одного фонового потока загрузки обложек.
    art_req_tx: Sender<(String, PathBuf, Track, u32)>,
    /// Результаты фоновой загрузки обложек: ключ -> изображение.
    art_res_rx: Receiver<(String, Option<ColorImage>)>,
    /// Пользователь в данный момент перетаскивает ползунок прогресса.
    seeking: bool,
    /// Предыдущий запуск завершился ошибкой — не автопереключаем трек.
    had_audio_error: bool,
    /// Последние настройки/пути приложения.
    config: AppConfig,
    /// SQLite-хранилище (None при ошибке открытия — работаем на JSON-фолбэке).
    db: Option<db::Database>,
    /// Системные медиа-кнопки / MPRIS.
    media_keys: MediaControlsManager,
    /// Нужно ли принудительно переотправить метаданные в MPRIS.
    media_metadata_dirty: bool,
    /// Ключ трека, для которого уже отправлены метаданные.
    media_last_track_key: Option<String>,
    /// Момент последнего редкого тика синхронизации MPRIS.
    media_last_sync: Instant,
    /// Поле имени при сохранении темы.
    theme_name_input: String,
    /// JSON-текст для импорта темы.
    theme_import_input: String,
    /// Статус операций с темами.
    theme_status: Option<String>,

    // --- Фоновое сканирование локальных папок при старте ---
    is_scanning_local: bool,
    local_scan_tx: Sender<Vec<Track>>,
    local_scan_rx: Receiver<Vec<Track>>,

    // --- Плейлисты и история ---
    playlists: Vec<Playlist>,
    /// Открытый плейлист: `None` — сетка карточек, `Some(id)` — экран плейлиста.
    selected_playlist_id: Option<String>,
    /// Плейлист, из которого запущено текущее воспроизведение (для автоперехода).
    playlist_playback_id: Option<String>,
    /// Текущее значение поля переименования открытого плейлиста.
    playlist_rename_input: Option<String>,
    /// Момент клика по карточке плейлиста для замера времени открытия.
    playlist_open_started: Option<Instant>,
    playlist_name_input: String,
    playlist_add_track: Option<Track>,
    playlist_status: Option<String>,
    /// Открыта ли страница артиста.
    active_artist: Option<String>,
    /// Открыт ли режим Now Playing.
    now_playing_open: bool,
    /// Открыта ли правая панель Now Playing.
    right_panel_open: bool,
    /// Лайкнутые треки (хранятся в liked.json, питают плейлист «Liked»).
    liked_tracks: Vec<Track>,
    /// Короткий статус действий правой панели (например, URL скопирован).
    right_panel_notice: Option<String>,
    /// Статус операции с артистом онлайн.
    artist_status: Option<String>,
    /// Выбранный фильтр источника на странице артиста.
    artist_source_filter: ArtistSourceFilter,
    /// Индикация о копировании слов песни.
    lyrics_copy_notice: Option<String>,
    /// Показывать ли колонку текста в Now Playing.
    lyrics_visible: bool,
    /// Кэш текстов песен: ключ трека -> текст (None — не найден).
    lyrics_cache: HashMap<String, Option<String>>,
    /// Порядок вставки ключей кэша текстов для ограничения размера.
    lyrics_cache_order: VecDeque<String>,
    /// Ключ трека, для которого текст сейчас загружается в фоне.
    lyrics_loading_key: Option<String>,
    lyrics_tx: Sender<(String, Option<String>)>,
    lyrics_rx: Receiver<(String, Option<String>)>,
    history: Vec<Track>,

    // --- Единый кэш: закэшированные размеры и статус операций ---
    cache_sc_bytes: u64,
    cache_yt_bytes: u64,
    cache_covers_bytes: u64,
    cache_action_status: Option<String>,
    cache_progress: Vec<cache::CacheProgress>,
    cache_progress_done: HashMap<String, Instant>,
    cache_progress_dismissed: HashSet<String>,

    // --- Кэш YouTube ---
    is_caching: bool,
    cache_status: Option<String>,
    cache_request_id: u64,
    yt_cache_tx: Sender<(u64, usize, Result<PathBuf, String>)>,
    yt_cache_rx: Receiver<(u64, usize, Result<PathBuf, String>)>,

    // --- Вкладка SoundCloud ---
    sc_input: String,
    sc_results: Vec<Track>,
    sc_searching: bool,
    sc_status: Option<String>,
    sc_search_request_id: u64,
    sc_search_deadline: Option<Instant>,
    sc_search_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    sc_search_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    sc_cache_tx: Sender<(u64, usize, Result<PathBuf, String>)>,
    sc_cache_rx: Receiver<(u64, usize, Result<PathBuf, String>)>,
    is_sc_caching: bool,
    sc_cache_status: Option<String>,
    sc_cache_request_id: u64,

    // --- Home (SoundCloud): поиск и рекомендации ---
    home_input: String,
    home_results: Vec<SearchItem>,
    home_searching: bool,
    home_status: Option<String>,
    home_search_filter: HomeSearchFilter,
    home_duration_filter: SearchDurationFilter,
    home_cached_only: bool,
    home_sort: SearchSort,
    home_search_request_id: u64,
    home_search_deadline: Option<Instant>,
    home_search_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    home_search_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    home_sc_results: Vec<Track>,
    home_sc_searching: bool,
    home_sc_error: Option<String>,
    home_sc_fetched_for: Option<u64>,
    home_yt_results: Vec<Track>,
    home_yt_searching: bool,
    home_yt_error: Option<String>,
    home_yt_fetched_for: Option<u64>,
    home_yt_search_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    home_yt_search_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    home_yt_playlists: Vec<CommunityPlaylist>,
    home_yt_playlists_searching: bool,
    home_yt_playlists_fetched_for: Option<u64>,
    home_yt_playlists_tx: Sender<(u64, Result<Vec<CommunityPlaylist>, String>)>,
    home_yt_playlists_rx: Receiver<(u64, Result<Vec<CommunityPlaylist>, String>)>,
    search_online_cache: SearchOnlineCache,
    local_search_index: Vec<LocalSearchEntry>,
    local_search_index_fingerprint: Option<u64>,
    focus_home_search: bool,
    home_recommendations: Vec<Track>,
    home_recs_loading: bool,
    home_recs_error: Option<String>,
    home_recs_loaded: bool,
    home_recs_request_id: u64,
    home_recs_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    home_recs_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    home_yt_recommendations: Vec<Track>,
    home_yt_recs_loading: bool,
    home_yt_recs_error: Option<String>,
    home_yt_recs_request_id: u64,
    home_yt_recs_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    home_yt_recs_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    home_listen_again: Vec<Track>,
    home_long_time_no_see: Vec<Track>,
    home_shelves_filter: Option<HomeSourceFilter>,
    home_shelves_revision: u64,
    home_history_revision: u64,
    community_playlists: Vec<CommunityPlaylist>,
    community_playlists_loading: bool,
    community_playlists_loaded: bool,
    community_playlists_error: Option<String>,
    community_playlists_request_id: u64,
    community_playlists_tx: Sender<(u64, Result<Vec<CommunityPlaylist>, String>)>,
    community_playlists_rx: Receiver<(u64, Result<Vec<CommunityPlaylist>, String>)>,
    active_community_playlist: Option<CommunityPlaylist>,
    community_playlist_tracks: Vec<Track>,
    community_playlist_tracks_loading: bool,
    community_playlist_tracks_error: Option<String>,
    community_playlist_tracks_key: Option<String>,
    community_playlist_tracks_request_id: u64,
    community_playlist_tracks_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    community_playlist_tracks_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    saved_external_playlist_tracks_tx: Sender<(String, Result<Vec<Track>, String>)>,
    saved_external_playlist_tracks_rx: Receiver<(String, Result<Vec<Track>, String>)>,

    // --- Онлайн-данные артиста ---
    artist_online_cache: HashMap<String, ArtistOnlineData>,
    artist_online_order: VecDeque<String>,
    artist_online_pending: HashSet<String>,
    artist_online_error: Option<String>,
    artist_online_tx: Sender<(String, Result<ArtistOnlineData, String>)>,
    artist_online_rx: Receiver<(String, Result<ArtistOnlineData, String>)>,

    // --- Вкладка YouTube ---
    /// Поисковый запрос или ссылка/ID, введённые пользователем.
    yt_input: String,
    /// Результаты последнего поиска / добавленные по ссылке.
    yt_results: Vec<Track>,
    /// Похожие треки для выбранного YouTube-трека.
    yt_related: Vec<Track>,
    is_searching: bool,
    is_loading_related: bool,
    yt_status: Option<String>,
    /// ID YouTube-трека, выбранного для воспроизведения/«Похожего».
    yt_selected: Option<String>,
    /// Есть ли `yt-dlp` в PATH (проверяется при старте и на вкладке YouTube).
    yt_dlp_available: bool,
    yt_search_request_id: u64,
    yt_search_deadline: Option<Instant>,
    yt_search_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    yt_search_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    /// Канал похожих треков: (номер запроса, результат).
    yt_related_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    yt_related_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    /// Канал получения прямой аудиоссылки: (video_id, результат).
    yt_resolve_tx: Sender<(String, Result<String, String>)>,
    yt_resolve_rx: Receiver<(String, Result<String, String>)>,
    related_request_id: u64,
    pending_resolves: usize,

    // --- Настройки YouTube (cookies / авторизация) ---
    /// Fallback-клиент для yt-dlp
    player_client_fallback: bool,

    // --- Фоновый автопереход и пробуждение UI ---
    /// Сохранённый контекст egui, чтобы фоновые потоки будили UI.
    egui_ctx: egui::Context,
    /// Общее состояние с фоновым вотчером окончания трека.
    playback_shared: Arc<Mutex<PlaybackShared>>,
    /// События фонового автоперехода для UI.
    auto_advance_rx: Receiver<AutoAdvanceEvent>,
}

impl MusicApp {
    pub fn new(theme: Theme, ctx: egui::Context) -> Self {
        let config = storage::load_config();
        let playlists = storage::load_playlists();
        let history = storage::load_history();
        let db = match db::Database::open_default() {
            Ok(db) => Some(db),
            Err(err) => {
                eprintln!("[nmb][db] не удалось открыть SQLite, используется fallback: {err}");
                None
            }
        };

        let audio = spawn_audio_engine();
        let _ = audio.send(AudioCommand::SetVolume(config.volume));
        let audio_status = audio.status();
        let spectrum_data = audio.spectrum();
        let playback_shared = Arc::new(Mutex::new(PlaybackShared::default()));
        let (auto_advance_tx, auto_advance_rx) = mpsc::channel();
        spawn_playback_watcher(
            Arc::clone(&playback_shared),
            Arc::clone(&audio_status),
            audio.command_sender(),
            auto_advance_tx,
            ctx.clone(),
        );
        let debug_perf = std::env::var_os("NMB_DEBUG_PERF").is_some_and(|value| !value.is_empty());

        let mut player = PlayerState::default();
        player.volume = config.volume;
        player.shuffle = config.shuffle;
        player.repeat_one = config.repeat_one;

        let (yt_search_tx, yt_search_rx) = mpsc::channel();
        let (yt_related_tx, yt_related_rx) = mpsc::channel();
        let (yt_resolve_tx, yt_resolve_rx) = mpsc::channel();
        let (yt_cache_tx, yt_cache_rx) = mpsc::channel();
        let (sc_search_tx, sc_search_rx) = mpsc::channel();
        let (sc_cache_tx, sc_cache_rx) = mpsc::channel();
        let (home_search_tx, home_search_rx) = mpsc::channel();
        let (home_yt_search_tx, home_yt_search_rx) = mpsc::channel();
        let (home_yt_playlists_tx, home_yt_playlists_rx) = mpsc::channel();
        let (home_recs_tx, home_recs_rx) = mpsc::channel();
        let (home_yt_recs_tx, home_yt_recs_rx) = mpsc::channel();
        let (community_playlists_tx, community_playlists_rx) = mpsc::channel();
        let (community_playlist_tracks_tx, community_playlist_tracks_rx) = mpsc::channel();
        let (saved_external_playlist_tracks_tx, saved_external_playlist_tracks_rx) =
            mpsc::channel();
        let (local_scan_tx, local_scan_rx) = mpsc::channel();
        let (cover_tx, cover_rx) = mpsc::channel();
        let (lyrics_tx, lyrics_rx) = mpsc::channel();
        let (artist_online_tx, artist_online_rx) = mpsc::channel();
        let (art_req_tx, art_req_rx) =
            mpsc::channel::<(String, PathBuf, Track, u32)>();
        let (art_res_tx, art_res_rx) = mpsc::channel::<(String, Option<ColorImage>)>();
        std::thread::spawn(move || {
            while let Ok((key, cache_dir, track, size)) = art_req_rx.recv() {
                let image = if size == covers::COVER_THUMB_SIZE {
                    covers::get_cover_or_default(&cache_dir, &track)
                } else {
                    covers::load_cover_image_sized(&cache_dir, &track, size)
                };
                let _ = art_res_tx.send((key, image));
            }
        });

        let muted_volume = if config.volume > 0.001 {
            config.volume
        } else {
            0.7
        };
        let folders = config.local_folders.clone();
        let scan_language = config.language;
        let is_scanning_local = !folders.is_empty();
        if is_scanning_local {
            let tx = local_scan_tx.clone();
            std::thread::spawn(move || {
                let tracks = scan_folders(&folders, scan_language);
                let _ = tx.send(tracks);
            });
        }

        let cache_base = config.cache_dir();
        let cache_sc_bytes = cache::dir_size_bytes(&cache::soundcloud_dir(&cache_base));
        let cache_yt_bytes = cache::dir_size_bytes(&cache::youtube_dir(&cache_base));
        let cache_covers_bytes = cache::dir_size_bytes(&cache::covers_dir(&cache_base));

        Self {
            theme,
            audio,
            audio_status,
            spectrum_data,
            spectrum_targets: vec![0.0; SPECTRUM_BARS],
            spectrum_bars: vec![0.0; SPECTRUM_BARS],
            spectrum_peaks: vec![0.0; SPECTRUM_BARS],
            spectrum_last_tick: Instant::now(),
            player,
            muted_volume,
            debug_perf,
            search_query: String::new(),
            search_category: SearchCategory::All,
            queue_query: String::new(),
            queue_status: None,
            local_tracks: Vec::new(),
            queue: Vec::new(),
            active_input_tab: None,
            error: None,
            started: false,
            current_audio_path: None,
            current_cover: None,
            cover_track_key: None,
            cover_request_id: 0,
            is_loading_cover: false,
            cover_tx,
            cover_rx,
            art_cache: HashMap::new(),
            art_cache_lru: VecDeque::new(),
            art_pending: HashSet::new(),
            art_requests_this_frame: 0,
            art_req_tx,
            art_res_rx,
            seeking: false,
            had_audio_error: false,
            config,
            db,
            media_keys: MediaControlsManager::new(),
            media_metadata_dirty: true,
            media_last_track_key: None,
            media_last_sync: Instant::now(),
            theme_name_input: String::new(),
            theme_import_input: String::new(),
            theme_status: None,
            is_scanning_local,
            local_scan_tx,
            local_scan_rx,
            playlists,
            selected_playlist_id: None,
            playlist_playback_id: None,
            playlist_rename_input: None,
            playlist_open_started: None,
            active_artist: None,
            now_playing_open: false,
            right_panel_open: false,
            liked_tracks: storage::load_liked(),
            right_panel_notice: None,
            artist_status: None,
            artist_source_filter: ArtistSourceFilter::All,
            lyrics_copy_notice: None,
            lyrics_visible: false,
            lyrics_cache: HashMap::new(),
            lyrics_cache_order: VecDeque::new(),
            lyrics_loading_key: None,
            lyrics_tx,
            lyrics_rx,
            artist_online_cache: HashMap::new(),
            artist_online_order: VecDeque::new(),
            artist_online_pending: HashSet::new(),
            artist_online_error: None,
            artist_online_tx,
            artist_online_rx,
            playlist_name_input: String::new(),
            playlist_add_track: None,
            playlist_status: None,
            history,
            cache_sc_bytes,
            cache_yt_bytes,
            cache_covers_bytes,
            cache_action_status: None,
            cache_progress: Vec::new(),
            cache_progress_done: HashMap::new(),
            cache_progress_dismissed: HashSet::new(),
            is_caching: false,
            cache_status: None,
            cache_request_id: 0,
            yt_cache_tx,
            yt_cache_rx,
            sc_input: String::new(),
            sc_results: Vec::new(),
            sc_searching: false,
            sc_status: None,
            sc_search_request_id: 0,
            sc_search_deadline: None,
            sc_search_tx,
            sc_search_rx,
            sc_cache_tx,
            sc_cache_rx,
            is_sc_caching: false,
            sc_cache_status: None,
            sc_cache_request_id: 0,
            home_input: String::new(),
            home_results: Vec::new(),
            home_searching: false,
            home_status: None,
            home_search_filter: HomeSearchFilter::All,
            home_duration_filter: SearchDurationFilter::Any,
            home_cached_only: false,
            home_sort: SearchSort::Relevance,
            home_search_request_id: 0,
            home_search_deadline: None,
            home_search_tx,
            home_search_rx,
            home_sc_results: Vec::new(),
            home_sc_searching: false,
            home_sc_error: None,
            home_sc_fetched_for: None,
            home_yt_results: Vec::new(),
            home_yt_searching: false,
            home_yt_error: None,
            home_yt_fetched_for: None,
            home_yt_search_tx,
            home_yt_search_rx,
            home_yt_playlists: Vec::new(),
            home_yt_playlists_searching: false,
            home_yt_playlists_fetched_for: None,
            home_yt_playlists_tx,
            home_yt_playlists_rx,
            search_online_cache: SearchOnlineCache::default(),
            local_search_index: Vec::new(),
            local_search_index_fingerprint: None,
            focus_home_search: false,
            home_recommendations: Vec::new(),
            home_recs_loading: false,
            home_recs_error: None,
            home_recs_loaded: false,
            home_recs_request_id: 0,
            home_recs_tx,
            home_recs_rx,
            home_yt_recommendations: Vec::new(),
            home_yt_recs_loading: false,
            home_yt_recs_error: None,
            home_yt_recs_request_id: 0,
            home_yt_recs_tx,
            home_yt_recs_rx,
            home_listen_again: Vec::new(),
            home_long_time_no_see: Vec::new(),
            home_shelves_filter: None,
            home_shelves_revision: 0,
            home_history_revision: 0,
            community_playlists: Vec::new(),
            community_playlists_loading: false,
            community_playlists_loaded: false,
            community_playlists_error: None,
            community_playlists_request_id: 0,
            community_playlists_tx,
            community_playlists_rx,
            active_community_playlist: None,
            community_playlist_tracks: Vec::new(),
            community_playlist_tracks_loading: false,
            community_playlist_tracks_error: None,
            community_playlist_tracks_key: None,
            community_playlist_tracks_request_id: 0,
            community_playlist_tracks_tx,
            community_playlist_tracks_rx,
            saved_external_playlist_tracks_tx,
            saved_external_playlist_tracks_rx,
            yt_input: String::new(),
            yt_results: Vec::new(),
            yt_related: Vec::new(),
            is_searching: false,
            is_loading_related: false,
            yt_status: None,
            yt_selected: None,
            yt_dlp_available: youtube::is_yt_dlp_available(),
            yt_search_request_id: 0,
            yt_search_deadline: None,
            yt_search_tx,
            yt_search_rx,
            yt_related_tx,
            yt_related_rx,
            yt_resolve_tx,
            yt_resolve_rx,
            related_request_id: 0,
            pending_resolves: 0,
            player_client_fallback: false,
            egui_ctx: ctx,
            playback_shared,
            auto_advance_rx,
        }
    }

    fn current_track(&self) -> Option<&Track> {
        self.player
            .current_track
            .and_then(|index| self.player.playlist.get(index))
    }

    /// Отправляет команду перемотки, если трек уже запущен в аудио-движке.
    fn seek_to(&mut self, position_secs: f32) {
        let duration = self
            .current_track()
            .map(|track| track.duration_secs as f32)
            .unwrap_or(0.0);
        let position = if duration > 0.0 {
            position_secs.clamp(0.0, duration)
        } else {
            position_secs.max(0.0)
        };
        self.player.position_secs = position;
        if self.started {
            let _ = self.audio.send(AudioCommand::Seek(position));
        }
        self.media_keys.request_position_refresh();
    }

    /// Обновляет сглаженные полосы спектра и пики с учётом настроек анимаций.
    fn tick_spectrum(&mut self, ctx: &egui::Context) {
        self.spectrum_data.read_into(&mut self.spectrum_targets);
        let playing = self.player.is_playing;
        if !playing {
            self.spectrum_targets.fill(0.0);
        }
        let settings = ui_anim_settings(ctx);
        if settings.mode == AnimationsMode::Off {
            for index in 0..SPECTRUM_BARS {
                let value = self
                    .spectrum_targets
                    .get(index)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                if let Some(slot) = self.spectrum_bars.get_mut(index) {
                    *slot = value;
                }
                if let Some(peak) = self.spectrum_peaks.get_mut(index) {
                    *peak = value;
                }
            }
        } else {
            let now = Instant::now();
            let dt = now
                .saturating_duration_since(self.spectrum_last_tick)
                .as_secs_f32()
                .clamp(0.001, 0.2);
            self.spectrum_last_tick = now;
            let mode_boost = if settings.mode == AnimationsMode::Reduced {
                1.4
            } else {
                1.0
            };
            let speed = (settings.speed * mode_boost).max(0.1);
            let attack = 1.0 - (-dt / (0.045 / speed)).exp();
            let release = 1.0 - (-dt / (0.16 / speed)).exp();
            let peak_drop = dt * 0.55 * speed;
            for index in 0..SPECTRUM_BARS {
                let target = self
                    .spectrum_targets
                    .get(index)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                let current = self.spectrum_bars.get(index).copied().unwrap_or(0.0);
                let next = if target > current {
                    current + (target - current) * attack
                } else {
                    current + (target - current) * release
                };
                let next = if next < 0.002 {
                    0.0
                } else {
                    next.clamp(0.0, 1.0)
                };
                if let Some(slot) = self.spectrum_bars.get_mut(index) {
                    *slot = next;
                }
                let peak = self.spectrum_peaks.get(index).copied().unwrap_or(0.0);
                let next_peak = if next >= peak {
                    next
                } else {
                    (peak - peak_drop).max(next)
                };
                if let Some(slot) = self.spectrum_peaks.get_mut(index) {
                    *slot = if next_peak < 0.002 {
                        0.0
                    } else {
                        next_peak.clamp(0.0, 1.0)
                    };
                }
            }
        }

        let visible = self.now_playing_open || self.right_panel_open;
        if visible {
            let decaying = !animations_off(ctx)
                && (self.spectrum_bars.iter().any(|value| *value > 0.001)
                    || self.spectrum_peaks.iter().any(|value| *value > 0.001));
            if playing || decaying {
                ctx.request_repaint_after(Duration::from_millis(33));
            }
        }
    }

    /// Размер обложки текущего экрана: полноразмерная для Now Playing / правого drawer,
    /// компактная для нижней панели и списков.
    fn current_cover_size(&self) -> u32 {
        if self.now_playing_open || self.right_panel_open {
            covers::COVER_FULL_SIZE
        } else {
            covers::COVER_THUMB_SIZE
        }
    }

    /// Запускает фоновую загрузку обложки при смене текущего трека.
    fn ensure_cover_loading(&mut self, track: Option<&Track>) {
        let size = self.current_cover_size();
        let key = track.map(|t| format!("{}|{size}", track_cover_key(t)));
        if key == self.cover_track_key {
            return;
        }
        self.cover_request_id = self.cover_request_id.wrapping_add(1);
        self.cover_track_key = key;
        self.current_cover = None;
        self.is_loading_cover = false;

        let Some(track) = track.cloned() else {
            return;
        };
        let should_load = matches!(track.source, TrackSource::Local(_))
            || track
                .cover_url
                .as_deref()
                .is_some_and(|url| !url.trim().is_empty());
        if !should_load {
            return;
        }

        let request_id = self.cover_request_id;
        let tx = self.cover_tx.clone();
        let cache_dir = self.config.cache_dir();
        self.is_loading_cover = true;
        std::thread::spawn(move || {
            let image = covers::load_cover_image_sized(&cache_dir, &track, size);
            let _ = tx.send((request_id, image));
        });
    }

    fn drain_cover_events(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((request_id, image)) = self.cover_rx.try_recv() {
            if request_id != self.cover_request_id {
                continue;
            }
            received = true;
            self.is_loading_cover = false;
            let has_cover = image.is_some();
            let size = self.current_cover_size();
            self.current_cover = image.map(|image| {
                ctx.load_texture(
                    format!("cover_{request_id}_{size}"),
                    image,
                    TextureOptions::LINEAR,
                )
            });
            if has_cover {
                self.media_metadata_dirty = true;
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    /// Возвращает текстуру обложки из кэша и при необходимости ставит запрос
    /// в фоновую очередь (дедупликация по ключу трека и размеру).
    fn ensure_art_loaded(&mut self, track: &Track, size: u32) -> Option<TextureHandle> {
        let key = art_key_for(track, size);
        if let Some(texture) = self.art_cache.get(&key) {
            return texture.clone();
        }
        if self.art_pending.contains(&key) {
            return None;
        }
        if self.art_requests_this_frame >= MAX_ART_REQUESTS_PER_FRAME {
            return None;
        }
        self.art_requests_this_frame += 1;
        self.art_pending.insert(key.clone());
        let cache_dir = self.config.cache_dir();
        let _ = self.art_req_tx.send((key, cache_dir, track.clone(), size));
        None
    }

    /// Обложка первого трека плейлиста по индексу (асинхронно, компактное превью).
    fn playlist_cover_texture(
        &mut self,
        playlist_index: usize,
        size: u32,
    ) -> Option<TextureHandle> {
        let Some(playlist) = self.playlists.get(playlist_index) else {
            return None;
        };
        let Some(track) = playlist.tracks.first() else {
            return None;
        };
        let key = art_key_for(track, size);
        if let Some(texture) = self.art_cache.get(&key) {
            return texture.clone();
        }
        if self.art_pending.contains(&key) {
            return None;
        }
        if self.art_requests_this_frame >= MAX_ART_REQUESTS_PER_FRAME {
            return None;
        }
        self.art_requests_this_frame += 1;
        let cache_dir = self.config.cache_dir();
        self.art_pending.insert(key.clone());
        let _ = self.art_req_tx.send((key, cache_dir, track.clone(), size));
        None
    }

    /// Очищает кэш GPU-текстур обложек (сбрасывает и LRU-порядок).
    fn clear_art_cache(&mut self) {
        self.art_cache.clear();
        self.art_cache_lru.clear();
    }

    /// Забирает готовые обложки из фонового потока и обновляет текстуры.
    fn drain_art(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((key, image)) = self.art_res_rx.try_recv() {
            received = true;
            self.art_pending.remove(&key);
            let texture = image.map(|image| {
                ctx.load_texture(
                    format!("art_{key}"),
                    image,
                    TextureOptions::LINEAR,
                )
            });
            if texture.is_some() {
                self.media_metadata_dirty = true;
            }
            if !self.art_cache.contains_key(&key) {
                self.art_cache_lru.push_back(key.clone());
            }
            self.art_cache.insert(key, texture);
            while self.art_cache.len() > MAX_ART_TEXTURES {
                let Some(old) = self.art_cache_lru.pop_front() else {
                    break;
                };
                self.art_cache.remove(&old);
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    /// Текущее число закэшированных GPU-текстур (для perf-лога).
    fn cached_texture_count(&self) -> usize {
        self.art_cache
            .values()
            .filter(|texture| texture.is_some())
            .count()
            + usize::from(self.current_cover.is_some())
    }

    /// Ставит в очередь фоновое получение текста для текущего трека.
    fn ensure_now_playing_lyrics(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        if !self.lyrics_visible {
            return;
        }
        let key = lyrics::track_key(&track);
        if self.lyrics_cache.contains_key(&key)
            || self.lyrics_loading_key.as_deref() == Some(key.as_str())
        {
            return;
        }
        self.lyrics_loading_key = Some(key.clone());
        let tx = self.lyrics_tx.clone();
        let artist = track.artist.clone();
        let title = track.title.clone();
        std::thread::spawn(move || {
            let result = lyrics::fetch_lyrics(&artist, &title);
            let _ = tx.send((key, result));
        });
    }

    /// Забирает готовые тексты песен из фонового потока.
    fn drain_lyrics_events(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((key, result)) = self.lyrics_rx.try_recv() {
            received = true;
            if self.lyrics_loading_key.as_deref() == Some(key.as_str()) {
                self.lyrics_loading_key = None;
            }
            if !self.lyrics_cache.contains_key(&key) {
                self.lyrics_cache_order.push_back(key.clone());
            }
            self.lyrics_cache.insert(key, result);
            while self.lyrics_cache.len() > MAX_LYRICS_CACHE {
                let Some(old) = self.lyrics_cache_order.pop_front() else {
                    break;
                };
                self.lyrics_cache.remove(&old);
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    /// Устанавливает громкость и отправляет её в аудио-движок.
    fn set_volume(&mut self, volume: f32) {
        let volume = volume.clamp(0.0, 1.0);
        self.player.volume = volume;
        let _ = self.audio.send(AudioCommand::SetVolume(volume));
        self.error = None;
    }

    /// Переключает беззвучный режим, запоминая предыдущую громкость.
    fn toggle_mute(&mut self) {
        if self.player.volume > 0.001 {
            self.muted_volume = self.player.volume;
            self.set_volume(0.0);
        } else {
            let volume = if self.muted_volume > 0.001 {
                self.muted_volume
            } else {
                0.7
            };
            self.set_volume(volume);
        }
    }

    /// Изменяет громкость на `delta` (для клавиатуры).
    fn nudge_volume(&mut self, delta: f32) {
        let volume = (self.player.volume + delta).clamp(0.0, 1.0);
        if volume > 0.001 {
            self.muted_volume = volume;
        }
        self.set_volume(volume);
    }

    /// Глобальные горячие клавиши (только без активного поля ввода).
    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        let escape_pressed = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
        });
        if escape_pressed
            && self.active_input_tab == Some(Tab::Home)
            && !self.now_playing_open
            && self.active_artist.is_none()
            && self.playlist_add_track.is_none()
        {
            self.home_input.clear();
            self.reset_home_search();
            self.active_input_tab = None;
            ctx.memory_mut(|memory| {
                if let Some(focused) = memory.focused() {
                    memory.surrender_focus(focused);
                }
            });
            return;
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        if escape_pressed {
            if self.now_playing_open {
                self.now_playing_open = false;
                self.lyrics_copy_notice = None;
            } else if self.active_artist.is_some() {
                self.active_artist = None;
                self.artist_status = None;
                self.artist_online_error = None;
            } else if self.active_community_playlist.is_some() {
                self.active_community_playlist = None;
            } else if self.playlist_add_track.is_some() {
                self.playlist_add_track = None;
            } else if self.right_panel_open {
                self.right_panel_open = false;
                self.right_panel_notice = None;
            } else {
                self.active_input_tab = None;
                ctx.memory_mut(|memory| {
                    if let Some(focused) = memory.focused() {
                        memory.surrender_focus(focused);
                    }
                });
            }
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Q)
        }) {
            self.right_panel_open = !self.right_panel_open;
            self.right_panel_notice = None;
        }
        let toggle_sidebar = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::B)
                || input.consume_key(egui::Modifiers::CTRL, egui::Key::B)
        });
        if toggle_sidebar {
            self.config.sidebar_collapsed = !self.config.sidebar_collapsed;
            self.persist_config();
            ctx.request_repaint();
        }
        let focus_search = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Slash)
                || input.consume_key(egui::Modifiers::CTRL, egui::Key::F)
        });
        if focus_search {
            if self.player.active_tab != Tab::Home {
                self.switch_tab(Tab::Home);
            }
            self.focus_home_search = true;
            self.active_input_tab = Some(Tab::Home);
            ctx.request_repaint();
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        }) {
            self.toggle_play();
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
        }) {
            let target = (self.player.position_secs - 5.0).max(0.0);
            self.seek_to(target);
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
        }) {
            let target = self.player.position_secs + 5.0;
            self.seek_to(target);
        }
        let prev = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowLeft)
                || input.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowLeft)
        });
        if prev {
            self.skip(-1);
        }
        let next = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowRight)
                || input.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowRight)
        });
        if next {
            self.skip(1);
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
        }) {
            self.nudge_volume(0.05);
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
        }) {
            self.nudge_volume(-0.05);
        }
        if ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::M)
        }) {
            self.toggle_mute();
        }
    }

    /// Запускает отложенный онлайн-поиск после паузы ввода (debounce).
    fn tick_online_search_debounce(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let mut yt_request = false;
        let mut sc_request = false;
        let mut home_request = false;
        if let Some(deadline) = self.yt_search_deadline {
            if now >= deadline {
                self.yt_search_deadline = None;
                yt_request = !self.yt_input.trim().is_empty();
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }
        if let Some(deadline) = self.sc_search_deadline {
            if now >= deadline {
                self.sc_search_deadline = None;
                sc_request = !self.sc_input.trim().is_empty();
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }
        if let Some(deadline) = self.home_search_deadline {
            if now >= deadline {
                self.home_search_deadline = None;
                home_request = !self.home_input.trim().is_empty();
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }
        if yt_request {
            self.start_yt_search();
        }
        if sc_request {
            self.start_sc_search();
        }
        if home_request {
            let query = self.home_input.clone();
            self.record_search_history(&query);
            self.start_home_search(false);
        }
    }

    fn play_local_file(&mut self, path: PathBuf) {
        self.bump_playback_action();
        self.error = None;
        self.player.position_secs = 0.0;
        self.had_audio_error = false;
        let current = self.current_track().cloned();
        let audio_path = path.clone();
        if self.audio.send(AudioCommand::Play(path)) {
            self.current_audio_path = Some(audio_path);
            self.player.is_playing = true;
            self.started = true;
            self.media_keys.request_position_refresh();
            if let Some(track) = current {
                self.record_history(track);
            }
        } else {
            self.current_audio_path = None;
            self.player.is_playing = false;
            self.started = false;
            self.error = Some(
                i18n::tr(self.config.language)
                    .error_audio_stream_ended
                    .to_owned(),
            );
        }
    }

    /// Меняет язык интерфейса, сбрасывает временные статусы и сразу сохраняет конфиг.
    fn set_language(&mut self, language: Language) {
        if self.config.language == language {
            return;
        }
        self.config.language = language;
        self.error = None;
        self.yt_status = None;
        self.sc_status = None;
        self.queue_status = None;
        self.playlist_status = None;
        self.cache_action_status = None;
        self.cache_status = None;
        self.sc_cache_status = None;
        self.theme_status = None;
        self.persist_config();
    }

    /// Пересчитывает закэшированные размеры подпапок единого кэша.
    fn refresh_cache_stats(&mut self) {
        let base = self.config.cache_dir();
        self.cache_sc_bytes = cache::dir_size_bytes(&cache::soundcloud_dir(&base));
        self.cache_yt_bytes = cache::dir_size_bytes(&cache::youtube_dir(&base));
        self.cache_covers_bytes = cache::dir_size_bytes(&cache::covers_dir(&base));
    }

    /// Удаляет конкретный сетевой трек из кэша и возвращает статус для UI.
    fn remove_cached_track(&mut self, track: &Track) -> String {
        let t = i18n::tr(self.config.language);
        let base = self.config.cache_dir();
        let playing = self.current_audio_path.as_deref();
        if let Some(playing) = playing {
            if let Some(path) = cache::track_cache_path(&base, track) {
                if paths_same(&path, playing) {
                    return t.status_stop_track_first.to_owned();
                }
            }
        }
        match cache::remove_track_from_cache(&base, track, playing) {
            Ok(removed) => {
                covers::remove_cover_for_track(&base, track);
                self.clear_art_cache();
                self.refresh_cache_stats();
                self.update_track_cached_in_db(track, false);
                if removed {
                    t.status_track_removed_from_cache.to_owned()
                } else {
                    t.status_track_not_cached.to_owned()
                }
            }
            Err(err) => {
                self.refresh_cache_stats();
                if self.current_audio_path.as_deref().is_some_and(|playing| {
                    cache::track_cache_path(&base, track)
                        .is_some_and(|path| paths_same(&path, playing))
                }) {
                    t.status_stop_track_first.to_owned()
                } else {
                    err
                }
            }
        }
    }

    /// Полностью очищает общий кэш, кроме текущего воспроизводимого файла.
    fn clear_all_cache_action(&mut self) {
        let t = i18n::tr(self.config.language);
        let base = self.config.cache_dir();
        let exclude = self.current_audio_path.as_deref();
        match cache::clear_all_cache(&base, exclude) {
            Ok((files, bytes)) => {
                self.clear_art_cache();
                self.refresh_cache_stats();
                if let Some(db) = self.db.as_ref() {
                    if let Err(err) = db.set_all_online_uncached() {
                        eprintln!("[nmb][db] ошибка сброса статуса кэша треков: {err}");
                    }
                }
                self.cache_action_status = Some(
                    t.status_cache_cleared
                        .replace("{files}", &files.to_string())
                        .replace("{size}", &format_mb(bytes, t.mb_unit)),
                );
            }
            Err(err) => {
                self.refresh_cache_stats();
                self.cache_action_status = Some(
                    t.status_cache_clear_failed.replace("{error}", &err),
                );
            }
        }
    }

    /// Открывает страницу артиста и закрывает Now Playing, чтобы не перекрывал его.
    fn open_artist(&mut self, artist: String, ctx: &egui::Context) {
        let artist = artist.trim().to_owned();
        if artist.is_empty() {
            return;
        }
        let changed_artist = self.active_artist.as_deref() != Some(artist.as_str());
        self.active_artist = Some(artist.clone());
        self.artist_status = None;
        self.now_playing_open = false;
        self.lyrics_copy_notice = None;
        if changed_artist {
            self.artist_source_filter = ArtistSourceFilter::All;
            self.artist_online_error = None;
        }
        self.ensure_artist_online(&artist, ctx);
    }

    /// Обеспечивает фоновую загрузку онлайн-треков артиста из SoundCloud и YouTube.
    fn ensure_artist_online(&mut self, artist: &str, ctx: &egui::Context) {
        let artist_key = normalize_artist_token(artist);
        if self.artist_online_cache.contains_key(&artist_key)
            || self.artist_online_pending.contains(&artist_key)
            || self.artist_online_error.is_some()
        {
            return;
        }
        self.artist_online_pending.insert(artist_key.clone());
        self.artist_online_error = None;
        let artist_name = artist.trim().to_owned();
        let cookies = self.yt_cookies();
        let tx = self.artist_online_tx.clone();
        let error_text = i18n::tr(self.config.language)
            .online_load_failed
            .to_owned();
        std::thread::spawn(move || {
            let sc = soundcloud::search_tracks(artist_name.clone(), MAX_SEARCH_RESULTS)
                .unwrap_or_default();
            let yt = youtube::search_tracks(artist_name.clone(), MAX_SEARCH_RESULTS, &cookies)
                .unwrap_or_default();
            let soundcloud = sc
                .into_iter()
                .map(|track| ArtistOnlineTrack { track, plays: None })
                .collect::<Vec<_>>();
            let youtube = yt
                .into_iter()
                .map(|track| ArtistOnlineTrack { track, plays: None })
                .collect::<Vec<_>>();
            let result = if soundcloud.is_empty() && youtube.is_empty() {
                Err(error_text)
            } else {
                Ok(ArtistOnlineData {
                    soundcloud,
                    youtube,
                })
            };
            let _ = tx.send((artist_key, result));
        });
        ctx.request_repaint();
    }

    /// Забирает результаты фоновой загрузки онлайн-треков артиста.
    fn drain_artist_online(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((key, result)) = self.artist_online_rx.try_recv() {
            received = true;
            self.artist_online_pending.remove(&key);
            match result {
                Ok(data) => {
                    if !self.artist_online_cache.contains_key(&key) {
                        self.artist_online_order.push_back(key.clone());
                    }
                    self.artist_online_cache.insert(key, data);
                    while self.artist_online_cache.len() > MAX_ARTIST_ONLINE_CACHE {
                        let Some(old) = self.artist_online_order.pop_front() else {
                            break;
                        };
                        self.artist_online_cache.remove(&old);
                    }
                    self.artist_online_error = None;
                }
                Err(message) => {
                    let active = self
                        .active_artist
                        .as_deref()
                        .map(normalize_artist_token)
                        .is_some_and(|active| active == key);
                    if active {
                        self.artist_online_error = Some(message);
                    }
                }
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    /// Сбрасывает ошибку и повторно запускает загрузку онлайн-треков.
    fn retry_artist_online(&mut self, artist: &str, ctx: &egui::Context) {
        let key = normalize_artist_token(artist);
        self.artist_online_cache.remove(&key);
        self.artist_online_order.retain(|item| item != &key);
        self.artist_online_pending.remove(&key);
        self.artist_online_error = None;
        self.ensure_artist_online(artist, ctx);
    }

    fn persist_config(&mut self) {
        self.config.volume = self.player.volume;
        self.config.shuffle = self.player.shuffle;
        self.config.repeat_one = self.player.repeat_one;
        self.config.theme = self.theme.clone();
        if let Err(err) = storage::save_config(&self.config) {
            eprintln!("[nmb] не удалось сохранить настройки: {err}");
        }
    }

    fn save_playlists(&self) {
        if let Err(err) = storage::save_playlists(&self.playlists) {
            eprintln!("[nmb] не удалось сохранить плейлисты: {err}");
        }
    }

    fn record_history(&mut self, track: Track) {
        if let Some(db) = self.db.as_ref() {
            let cache_dir = self.config.cache_dir();
            let is_cached = matches!(track.source, TrackSource::Local(_))
                || cache::is_track_cached(&cache_dir, &track);
            if let Err(err) = db.record_track_played(&track, is_cached, db::unix_now()) {
                eprintln!("[nmb][db] ошибка записи истории прослушиваний: {err}");
            }
        }
        self.home_history_revision = self.home_history_revision.wrapping_add(1);
        if storage::push_history(&mut self.history, track) {
            if let Err(err) = storage::save_history(&self.history) {
                eprintln!("[nmb] не удалось сохранить историю: {err}");
            }
        }
    }

    fn playlist_playback_tracks(&self) -> Vec<Track> {
        let Some(id) = self.playlist_playback_id.as_deref() else {
            return Vec::new();
        };
        if let Some(system) = SystemPlaylist::from_id(id) {
            return self.smart_playlist_tracks(system);
        }
        self.playlists
            .iter()
            .find(|playlist| playlist.id == id)
            .map(|playlist| playlist.tracks.clone())
            .unwrap_or_default()
    }

    /// Запускает плейлист с первого трека (или в перемешанном порядке) и
    /// помещает его треки в очередь воспроизведения.
    fn play_playlist_from_start(&mut self, playlist_id: &str, shuffled: bool) {
        let Some(playlist) = self
            .playlists
            .iter()
            .find(|playlist| playlist.id == playlist_id)
            .cloned()
        else {
            return;
        };
        if playlist.tracks.is_empty() {
            return;
        }
        let mut tracks = playlist.tracks;
        if shuffled {
            shuffle_tracks(&mut tracks);
        }
        self.stop_audio();
        self.playlist_playback_id = Some(playlist.id.clone());
        self.selected_playlist_id = Some(playlist.id);
        self.queue = tracks.clone();
        self.player.playlist = tracks;
        self.player.current_track = Some(0);
        self.play_current();
    }

    fn new_playlist_id(&self) -> String {
        let base = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let mut id = format!("pl-{base}");
        let mut suffix = 1_u32;
        while self.playlists.iter().any(|playlist| playlist.id == id) {
            id = format!("pl-{base}-{suffix}");
            suffix += 1;
        }
        id
    }

    fn drain_local_scan(&mut self) {
        let mut changed = false;
        while let Ok(tracks) = self.local_scan_rx.try_recv() {
            self.is_scanning_local = false;
            let mut known: HashSet<PathBuf> = self
                .local_tracks
                .iter()
                .filter_map(|track| match &track.source {
                    TrackSource::Local(path) => Some(path.clone()),
                    TrackSource::YouTube(_) | TrackSource::SoundCloud { .. } => None,
                })
                .collect();
            for track in tracks {
                if let TrackSource::Local(path) = &track.source {
                    if known.insert(path.clone()) {
                        self.local_tracks.push(track);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.sync_tracks_to_db(&self.local_tracks);
        }
    }

    /// Отправляет команду Play для текущего трека.
    fn play_current(&mut self) {
        let Some(index) = self.player.current_track else {
            return;
        };
        let Some(source) = self
            .player
            .playlist
            .get(index)
            .map(|track| track.source.clone())
        else {
            return;
        };

        self.bump_playback_action();
        self.cache_request_id = self.cache_request_id.wrapping_add(1);
        self.sc_cache_request_id = self.sc_cache_request_id.wrapping_add(1);
        let request_id = self.cache_request_id;
        let sc_request_id = self.sc_cache_request_id;
        let track_title = self
            .player
            .playlist
            .get(index)
            .map(|track| track.title.clone())
            .unwrap_or_default();
        self.is_caching = false;
        self.cache_status = None;
        self.is_sc_caching = false;
        self.sc_cache_status = None;

        match source {
            TrackSource::Local(path) => {
                self.play_local_file(path);
            }
            TrackSource::YouTube(video_id) => {
                self.player.is_playing = false;
                self.started = false;
                self.is_caching = true;
                let t = i18n::tr(self.config.language);
                self.cache_status = Some(t.status_caching.to_owned());
                self.yt_status = Some(t.status_caching.to_owned());

                let cookies = self.yt_cookies();
                let cache_dir = self.config.youtube_cache_dir();
                let max_bytes = self.config.max_cache_mb.saturating_mul(1024 * 1024);
                let tx = self.yt_cache_tx.clone();
                let repaint = self.egui_ctx.clone();
                std::thread::spawn(move || {
                    let result = youtube::download_to_cache_with_progress(
                        &video_id,
                        &cache_dir,
                        &cookies,
                        &track_title,
                        || repaint.request_repaint(),
                    );
                    if result.is_ok() {
                        let _ = youtube::enforce_cache_limit(&cache_dir, max_bytes);
                    }
                    let _ = tx.send((request_id, index, result));
                    repaint.request_repaint();
                });
            }
            TrackSource::SoundCloud { id, url } => {
                self.player.is_playing = false;
                self.started = false;
                self.is_sc_caching = true;
                let t = i18n::tr(self.config.language);
                self.sc_cache_status = Some(t.status_caching.to_owned());
                self.sc_status = Some(t.status_caching.to_owned());

                let cache_root = self.config.soundcloud_cache_root();
                let tx = self.sc_cache_tx.clone();
                let repaint = self.egui_ctx.clone();
                std::thread::spawn(move || {
                    let result = soundcloud::download_to_cache_with_progress(
                        &id,
                        &url,
                        &cache_root,
                        &track_title,
                        || repaint.request_repaint(),
                    );
                    let _ = tx.send((sc_request_id, index, result));
                    repaint.request_repaint();
                });
            }
        }
    }

    fn stop_audio(&mut self) {
        self.bump_playback_action();
        let _ = self.audio.send(AudioCommand::Stop);
        self.started = false;
        self.current_audio_path = None;
        self.player.is_playing = false;
        self.cache_request_id = self.cache_request_id.wrapping_add(1);
        self.is_caching = false;
        self.cache_status = None;
        self.sc_cache_request_id = self.sc_cache_request_id.wrapping_add(1);
        self.is_sc_caching = false;
        self.sc_cache_status = None;
    }

    /// Отмечает явное действие пользователя, чтобы фоновый вотчер не сделал
    /// лишнее автопереключение и не перезаписал состояние UI.
    fn bump_playback_action(&mut self) {
        if let Ok(mut shared) = self.playback_shared.lock() {
            shared.user_seq = shared.user_seq.wrapping_add(1);
            shared.awaiting_app_apply = false;
        }
    }

    /// Список запасного источника для автоперехода по активной вкладке.
    fn fallback_tracks_for_advance(&self) -> Vec<Track> {
        match self.player.active_tab {
            Tab::Library => self.local_tracks.clone(),
            Tab::Home => {
                if self.active_community_playlist.is_some() {
                    self.community_playlist_tracks.clone()
                } else if self.home_input.trim().is_empty() {
                    self.home_recommendations.clone()
                } else {
                    self.home_search_tracks()
                }
            }
            Tab::YouTube => self.yt_results.clone(),
            Tab::SoundCloud => self.sc_results.clone(),
            Tab::Queue => Vec::new(),
            Tab::Playlists => self.playlist_playback_tracks(),
            Tab::History => self.history.clone(),
            Tab::Settings => Vec::new(),
        }
    }

    /// Дешёвая подпись состояния, влияющего на автопереход.
    fn playback_snapshot_signature(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.player.repeat_one.hash(&mut hasher);
        self.player.shuffle.hash(&mut hasher);
        let tab_tag = match self.player.active_tab {
            Tab::Library => 0_u8,
            Tab::Home => 1,
            Tab::YouTube => 2,
            Tab::SoundCloud => 3,
            Tab::Queue => 4,
            Tab::Playlists => 5,
            Tab::History => 6,
            Tab::Settings => 7,
        };
        tab_tag.hash(&mut hasher);
        match self.config.cookies_mode {
            YoutubeCookiesMode::Off => 0_u8,
            YoutubeCookiesMode::File => 1,
            YoutubeCookiesMode::Browser => 2,
        }
        .hash(&mut hasher);
        self.config.cookies_file.hash(&mut hasher);
        self.config.cookies_browser.hash(&mut hasher);
        self.queue.len().hash(&mut hasher);
        if let Some(first) = self.queue.first() {
            hash_track_identity(first, &mut hasher);
        }
        if let Some(last) = self.queue.last() {
            hash_track_identity(last, &mut hasher);
        }
        self.local_tracks.len().hash(&mut hasher);
        self.yt_results.len().hash(&mut hasher);
        if let Some(first) = self.yt_results.first() {
            hash_track_identity(first, &mut hasher);
        }
        if let Some(last) = self.yt_results.last() {
            hash_track_identity(last, &mut hasher);
        }
        self.sc_results.len().hash(&mut hasher);
        if let Some(first) = self.sc_results.first() {
            hash_track_identity(first, &mut hasher);
        }
        if let Some(last) = self.sc_results.last() {
            hash_track_identity(last, &mut hasher);
        }
        self.history.len().hash(&mut hasher);
        if let Some(last) = self.history.last() {
            hash_track_identity(last, &mut hasher);
        }
        self.playlist_playback_id.hash(&mut hasher);
        self.playlists.len().hash(&mut hasher);
        for playlist in &self.playlists {
            playlist.id.hash(&mut hasher);
            playlist.tracks.len().hash(&mut hasher);
        }
        if let Some(id) = self.playlist_playback_id.as_deref() {
            if let Some(playlist) = self.playlists.iter().find(|p| p.id == id) {
                if let Some(first) = playlist.tracks.first() {
                    hash_track_identity(first, &mut hasher);
                }
                if let Some(last) = playlist.tracks.last() {
                    hash_track_identity(last, &mut hasher);
                }
            }
        }
        self.player.playlist.len().hash(&mut hasher);
        self.player.current_track.hash(&mut hasher);
        if let Some(track) = self.current_track() {
            hash_track_identity(track, &mut hasher);
        }
        hasher.finish()
    }

    /// Публикует актуальный снимок состояния для фонового вотчера.
    fn sync_shared_playback(&mut self) {
        let signature = self.playback_snapshot_signature();
        {
            let Ok(shared) = self.playback_shared.lock() else {
                return;
            };
            if shared.awaiting_app_apply || shared.signature == signature {
                return;
            }
        }
        let cookies = self.yt_cookies();
        let snapshot = PlaybackShared {
            signature,
            user_seq: 0,
            awaiting_app_apply: false,
            repeat_one: self.player.repeat_one,
            shuffle: self.player.shuffle,
            queue: self.queue.clone(),
            fallback_tracks: self.fallback_tracks_for_advance(),
            playlist: self.player.playlist.clone(),
            current_index: self.player.current_track,
            cookies_browser: cookies.cookies_browser,
            cookies_file: cookies.cookies_file,
            player_client_fallback: self.player_client_fallback,
            youtube_cache_dir: self.config.youtube_cache_dir(),
            soundcloud_cache_root: self.config.soundcloud_cache_root(),
            max_cache_bytes: self.config.max_cache_mb.saturating_mul(1024 * 1024),
        };
        if let Ok(mut shared) = self.playback_shared.lock() {
            if shared.awaiting_app_apply {
                return;
            }
            let user_seq = shared.user_seq;
            *shared = snapshot;
            shared.user_seq = user_seq;
        }
    }

    /// Применяет события фонового автоперехода, накопившиеся, пока UI был скрыт.
    fn drain_auto_advance_events(&mut self, ctx: &egui::Context) {
        let mut applied = false;
        loop {
            let event = match self.auto_advance_rx.try_recv() {
                Ok(event) => event,
                Err(_) => break,
            };
            match event {
                AutoAdvanceEvent::Started {
                    generation,
                    playlist,
                    index,
                    audio_path,
                } => {
                    let valid = self
                        .playback_shared
                        .lock()
                        .map(|mut shared| {
                            if shared.user_seq != generation {
                                return false;
                            }
                            shared.awaiting_app_apply = false;
                            true
                        })
                        .unwrap_or(false);
                    if !valid {
                        continue;
                    }
                    let Some(track) = playlist.get(index).cloned() else {
                        continue;
                    };
                    applied = true;
                    self.cache_request_id = self.cache_request_id.wrapping_add(1);
                    self.sc_cache_request_id = self.sc_cache_request_id.wrapping_add(1);
                    self.is_caching = false;
                    self.cache_status = None;
                    self.is_sc_caching = false;
                    self.sc_cache_status = None;
                    self.player.playlist = playlist;
                    self.player.current_track = Some(index);
                    self.player.is_playing = true;
                    self.player.position_secs = 0.0;
                    self.started = true;
                    self.current_audio_path = Some(audio_path);
                    self.had_audio_error = false;
                    self.error = None;
                    self.seeking = false;
                    let language = self.config.language;
                    let t = i18n::tr(language);
                    match &track.source {
                        TrackSource::YouTube(_) => {
                            self.yt_status = Some(t.status_done.to_owned());
                        }
                        TrackSource::SoundCloud { .. } => {
                            self.sc_status = Some(t.status_done.to_owned());
                        }
                        TrackSource::Local(_) => {}
                    }
                    self.record_history(track);
                    self.media_metadata_dirty = true;
                    self.media_keys.request_position_refresh();
                }
                AutoAdvanceEvent::Error {
                    generation,
                    message,
                } => {
                    let valid = self
                        .playback_shared
                        .lock()
                        .map(|mut shared| {
                            if shared.user_seq != generation {
                                return false;
                            }
                            shared.awaiting_app_apply = false;
                            true
                        })
                        .unwrap_or(false);
                    if !valid {
                        continue;
                    }
                    applied = true;
                    self.player.is_playing = false;
                    self.started = false;
                    self.current_audio_path = None;
                    self.error = Some(message.clone());
                    self.yt_status = Some(message.clone());
                    self.sc_status = Some(message);
                }
            }
        }
        if applied {
            ctx.request_repaint();
        }
    }

    /// Запуск/возобновление воспроизведения (кнопка Play и MPRIS Play).
    fn play_playback(&mut self) {
        if self.player.playlist.is_empty() || self.player.is_playing {
            return;
        }
        if self.started {
            self.bump_playback_action();
            let _ = self.audio.send(AudioCommand::Resume);
            self.player.is_playing = true;
            self.error = None;
        } else {
            self.play_current();
        }
    }

    /// Пауза текущего трека (кнопка Pause и MPRIS Pause).
    fn pause_playback(&mut self) {
        if !self.player.is_playing {
            return;
        }
        self.bump_playback_action();
        let _ = self.audio.send(AudioCommand::Pause);
        self.player.is_playing = false;
        self.error = None;
    }

    fn toggle_play(&mut self) {
        if self.player.playlist.is_empty() {
            return;
        }
        if self.player.is_playing {
            self.pause_playback();
        } else {
            self.play_playback();
        }
    }

    fn skip(&mut self, delta: isize) {
        let len = self.player.playlist.len();
        if len == 0 {
            return;
        }
        let next = match self.player.current_track {
            Some(current) => (current as isize + delta).rem_euclid(len as isize) as usize,
            None if delta >= 0 => 0,
            None => len - 1,
        };
        self.stop_audio();
        self.player.current_track = Some(next);
        self.play_current();
    }

    /// Переключает вкладку, сохраняя все введённые данные и списки треков.
    /// Сбрасывается только флаг редактирования поля вкладки, с которой ушли.
    /// Видим ли раздел в левом сайдбаре. Settings всегда доступен.
    fn sidebar_tab_visible(&self, tab: Tab) -> bool {
        match tab {
            Tab::Home => self.config.sidebar_show_home,
            Tab::Library => self.config.sidebar_show_library,
            Tab::YouTube => self.config.sidebar_show_youtube,
            Tab::SoundCloud => self.config.sidebar_show_soundcloud,
            Tab::Queue => self.config.sidebar_show_queue,
            Tab::Playlists => self.config.sidebar_show_playlists,
            Tab::History => self.config.sidebar_show_history,
            Tab::Settings => true,
        }
    }

    fn first_visible_sidebar_tab(&self) -> Option<Tab> {
        [
            Tab::Home,
            Tab::Library,
            Tab::YouTube,
            Tab::SoundCloud,
            Tab::Queue,
            Tab::Playlists,
            Tab::History,
            Tab::Settings,
        ]
        .into_iter()
        .find(|&tab| self.sidebar_tab_visible(tab))
    }

    /// Если активный раздел скрыт — переключаем на первый видимый.
    fn ensure_active_tab_visible(&mut self) {
        if self.sidebar_tab_visible(self.player.active_tab) {
            return;
        }
        if let Some(tab) = self.first_visible_sidebar_tab() {
            self.switch_tab(tab);
        }
    }

    fn switch_tab(&mut self, tab: Tab) {
        let entering_home = tab == Tab::Home && self.player.active_tab != Tab::Home;
        if self.player.active_tab != tab {
            if let Some(active) = self.active_input_tab {
                if active != tab {
                    self.active_input_tab = None;
                }
            }
            self.player.active_tab = tab;
        }
        if entering_home {
            self.home_recs_loaded = false;
        }
        self.active_artist = None;
        self.artist_status = None;
        self.artist_online_error = None;
        self.active_community_playlist = None;
    }

    fn yt_cookies(&self) -> youtube::YtDlpCookies {
        let (cookies_browser, cookies_file) = match self.config.cookies_mode {
            YoutubeCookiesMode::Off => (None, None),
            YoutubeCookiesMode::File => (
                None,
                self.config
                    .cookies_file
                    .as_deref()
                    .map(str::trim)
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from),
            ),
            YoutubeCookiesMode::Browser => (
                self.config
                    .cookies_browser
                    .as_deref()
                    .map(str::trim)
                    .filter(|browser| !browser.is_empty())
                    .map(str::to_owned),
                None,
            ),
        };
        youtube::YtDlpCookies {
            cookies_browser,
            cookies_file,
            player_client_fallback: self.player_client_fallback,
        }
    }

    fn start_yt_search(&mut self) {
        let t = i18n::tr(self.config.language);
        let query = self.yt_input.trim().to_owned();
        if query.is_empty() {
            self.yt_status = Some(t.status_empty_query.to_owned());
            return;
        }
        let cache_query = normalize_search_query(&query);
        if let Some(tracks) =
            self.get_cached_online_search(SEARCH_SOURCE_YT, &cache_query, Instant::now())
        {
            self.yt_search_deadline = None;
            self.yt_search_request_id = self.yt_search_request_id.wrapping_add(1);
            self.is_searching = false;
            let count = tracks.len();
            self.yt_results = tracks;
            self.yt_status = Some(
                t.status_found
                    .replace("{count}", &count.to_string()),
            );
            return;
        }
        self.yt_dlp_available = youtube::is_yt_dlp_available();
        if !self.yt_dlp_available {
            self.yt_status = Some(t.status_ytdlp_missing.to_owned());
            return;
        }
        self.yt_search_deadline = None;
        self.yt_search_request_id = self.yt_search_request_id.wrapping_add(1);
        let request_id = self.yt_search_request_id;
        self.is_searching = true;
        self.yt_status = Some(t.status_searching.to_owned());
        let cookies = self.yt_cookies();
        let tx = self.yt_search_tx.clone();
        std::thread::spawn(move || {
            let result = youtube::search_tracks(query, MAX_SEARCH_RESULTS, &cookies);
            let _ = tx.send((request_id, result));
        });
    }

    fn start_yt_related(&mut self, video_id: String) {
        self.related_request_id += 1;
        let request_id = self.related_request_id;
        self.is_loading_related = true;
        let cookies = self.yt_cookies();
        let tx = self.yt_related_tx.clone();
        std::thread::spawn(move || {
            let result = youtube::fetch_related(&video_id, MAX_SEARCH_RESULTS, &cookies);
            let _ = tx.send((request_id, result));
        });
    }

    fn drain_yt_events(&mut self) {
        while let Ok((request_id, result)) = self.yt_search_rx.try_recv() {
            if request_id != self.yt_search_request_id {
                continue;
            }
            self.is_searching = false;
            match result {
                Ok(mut tracks) => {
                    tracks.truncate(MAX_SEARCH_RESULTS);
                    let query = normalize_search_query(&self.yt_input);
                    if !query.is_empty() {
                        self.put_cached_online_search(SEARCH_SOURCE_YT, &query, &tracks);
                    }
                    let count = tracks.len();
                    self.yt_results = tracks;
                    self.yt_status = Some(
                        i18n::tr(self.config.language)
                            .status_found
                            .replace("{count}", &count.to_string()),
                    );
                }
                Err(message) => {
                    self.yt_status = Some(message);
                }
            }
        }

        while let Ok((request_id, result)) = self.yt_related_rx.try_recv() {
            if request_id != self.related_request_id {
                continue;
            }
            self.is_loading_related = false;
            match result {
                Ok(mut tracks) => {
                    tracks.truncate(MAX_SEARCH_RESULTS);
                    self.yt_related = tracks;
                }
                Err(_) => self.yt_related.clear(),
            }
        }
    }

    /// Подтягивает потокобезопасный снимок прогресса кэша и хранит завершённые
    /// задачи ещё пару секунд (или до нажатия «×»).
    fn drain_cache_progress(&mut self, ctx: &egui::Context) -> bool {
        const RETAIN_DONE: Duration = Duration::from_secs(2);
        let snapshot = cache::cache_progress_snapshot();
        let now = Instant::now();
        let active_ids: HashSet<String> =
            snapshot.iter().map(|item| item.track_id.clone()).collect();
        self.cache_progress_dismissed
            .retain(|id| active_ids.contains(id));

        for item in &snapshot {
            if self.cache_progress_dismissed.contains(&item.track_id) {
                continue;
            }
            self.cache_progress_done.remove(&item.track_id);
            if let Some(existing) = self
                .cache_progress
                .iter_mut()
                .find(|existing| existing.track_id == item.track_id)
            {
                *existing = item.clone();
            } else {
                self.cache_progress.push(item.clone());
            }
        }

        let mut next_repaint: Option<Duration> = None;
        self.cache_progress.retain(|item| {
            if active_ids.contains(&item.track_id) {
                return true;
            }
            let done_at = *self
                .cache_progress_done
                .entry(item.track_id.clone())
                .or_insert(now);
            let elapsed = now.saturating_duration_since(done_at);
            if elapsed < RETAIN_DONE {
                let remaining = RETAIN_DONE - elapsed;
                next_repaint = Some(next_repaint.map_or(remaining, |old| old.min(remaining)));
                true
            } else {
                false
            }
        });
        let visible_ids: HashSet<String> = self
            .cache_progress
            .iter()
            .map(|item| item.track_id.clone())
            .collect();
        self.cache_progress_done
            .retain(|id, _| visible_ids.contains(id));
        if let Some(delay) = next_repaint {
            ctx.request_repaint_after(delay);
        }
        !snapshot.is_empty()
    }

    fn dismiss_cache_progress(&mut self, track_id: &str) {
        self.cache_progress
            .retain(|item| item.track_id != track_id);
        self.cache_progress_done.remove(track_id);
        self.cache_progress_dismissed.insert(track_id.to_owned());
    }

    fn drain_yt_cache(&mut self) {
        while let Ok((request_id, index, result)) = self.yt_cache_rx.try_recv() {
            if request_id != self.cache_request_id {
                continue;
            }
            self.is_caching = false;
            self.cache_status = None;
            self.refresh_cache_stats();
            match result {
                Ok(path) => {
                    if self.player.current_track == Some(index) {
                        if let Some(track) = self.player.playlist.get(index).cloned() {
                            self.update_track_cached_in_db(&track, true);
                        }
                        self.yt_status =
                            Some(i18n::tr(self.config.language).status_done.to_owned());
                        self.play_local_file(path);
                    }
                }
                Err(message) => {
                    self.player.is_playing = false;
                    self.started = false;
                    self.error = Some(message.clone());
                    self.yt_status = Some(message);
                }
            }
        }
    }

    fn start_sc_search(&mut self) {
        let t = i18n::tr(self.config.language);
        let query = self.sc_input.trim().to_owned();
        if query.is_empty() {
            self.sc_status = Some(t.status_empty_query.to_owned());
            return;
        }
        let cache_query = normalize_search_query(&query);
        if let Some(tracks) =
            self.get_cached_online_search(SEARCH_SOURCE_SC, &cache_query, Instant::now())
        {
            self.sc_search_deadline = None;
            self.sc_search_request_id = self.sc_search_request_id.wrapping_add(1);
            self.sc_searching = false;
            let count = tracks.len();
            self.sc_results = tracks;
            self.sc_status = Some(
                t.status_found
                    .replace("{count}", &count.to_string()),
            );
            return;
        }
        if !youtube::is_yt_dlp_available() {
            self.sc_status = Some(t.status_ytdlp_missing.to_owned());
            return;
        }
        self.sc_search_deadline = None;
        self.sc_search_request_id = self.sc_search_request_id.wrapping_add(1);
        let request_id = self.sc_search_request_id;
        self.sc_searching = true;
        self.sc_status = Some(t.status_searching.to_owned());
        let tx = self.sc_search_tx.clone();
        std::thread::spawn(move || {
            let result = soundcloud::search_tracks(query, MAX_SEARCH_RESULTS);
            let _ = tx.send((request_id, result));
        });
    }

    fn drain_sc_events(&mut self) {
        while let Ok((request_id, result)) = self.sc_search_rx.try_recv() {
            if request_id != self.sc_search_request_id {
                continue;
            }
            self.sc_searching = false;
            match result {
                Ok(mut tracks) => {
                    tracks.truncate(MAX_SEARCH_RESULTS);
                    let query = normalize_search_query(&self.sc_input);
                    if !query.is_empty() {
                        self.put_cached_online_search(SEARCH_SOURCE_SC, &query, &tracks);
                    }
                    let count = tracks.len();
                    self.sc_results = tracks;
                    self.sc_status = Some(
                        i18n::tr(self.config.language)
                            .status_found
                            .replace("{count}", &count.to_string()),
                    );
                }
                Err(message) => {
                    self.sc_status = Some(message);
                }
            }
        }

        while let Ok((request_id, index, result)) = self.sc_cache_rx.try_recv() {
            if request_id != self.sc_cache_request_id {
                continue;
            }
            self.is_sc_caching = false;
            self.sc_cache_status = None;
            self.refresh_cache_stats();
            match result {
                Ok(path) => {
                    if self.player.current_track == Some(index) {
                        if let Some(track) = self.player.playlist.get(index).cloned() {
                            self.update_track_cached_in_db(&track, true);
                        }
                        self.sc_status =
                            Some(i18n::tr(self.config.language).status_done.to_owned());
                        self.play_local_file(path);
                    }
                }
                Err(message) => {
                    self.player.is_playing = false;
                    self.started = false;
                    self.error = Some(message.clone());
                    self.sc_status = Some(message);
                }
            }
        }
    }

    /// Автопереход после естественного завершения трека (справочная логика;
    /// фактически его выполняет фоновый вотчер, чтобы работать при скрытом окне).
    #[allow(dead_code)]
    fn advance_after_finish(&mut self) {
        if self.player.repeat_one && self.player.current_track.is_some() {
            self.player.position_secs = 0.0;
            self.play_current();
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());

        // 1. Следующий трек из очереди.
        if let Some(next_index) = pick_next_index(
            &self.queue,
            current_source.as_ref(),
            self.player.shuffle,
        ) {
            self.player.playlist = self.queue.clone();
            self.player.current_track = Some(next_index);
            self.play_current();
            return;
        }

        // 2. Следующий трек из активного списка вкладки.
        let active_tracks = match self.player.active_tab {
            Tab::Library => Some(self.local_tracks.clone()),
            Tab::Home => Some(if self.active_community_playlist.is_some() {
                self.community_playlist_tracks.clone()
            } else if self.home_input.trim().is_empty() {
                self.home_recommendations.clone()
            } else {
                self.home_search_tracks()
            }),
            Tab::YouTube => Some(self.yt_results.clone()),
            Tab::SoundCloud => Some(self.sc_results.clone()),
            Tab::Queue => None,
            Tab::Playlists => Some(self.playlist_playback_tracks()),
            Tab::History => Some(self.history.clone()),
            Tab::Settings => None,
        };
        if let Some(tracks) = active_tracks {
            if let Some(next_index) =
                pick_next_index(&tracks, current_source.as_ref(), self.player.shuffle)
            {
                self.player.playlist = tracks;
                self.player.current_track = Some(next_index);
                self.play_current();
            }
        }
    }

    fn select_track_from(&mut self, list: TrackList, index: usize) {
        let tracks = match list {
            TrackList::Local => self.local_tracks.clone(),
            TrackList::Youtube => self.yt_results.clone(),
            TrackList::YoutubeRelated => self.yt_related.clone(),
            TrackList::SoundCloud => self.sc_results.clone(),
            TrackList::Queue => self.queue.clone(),
            TrackList::Playlist => self.playlist_playback_tracks(),
            TrackList::History => self.history.clone(),
            TrackList::Artist => self
                .active_artist
                .clone()
                .map(|artist| self.artist_matching_tracks(&artist))
                .unwrap_or_default(),
        };
        self.play_track_from_vec(tracks, index);
    }

    /// Запускает трек по индексу в заданном снимке списка треков.
    fn play_track_from_vec(&mut self, tracks: Vec<Track>, index: usize) {
        let Some(track) = tracks.get(index).cloned() else {
            return;
        };
        let already_current = self
            .current_track()
            .is_some_and(|current| current.source == track.source);
        if already_current {
            self.toggle_play();
            return;
        }
        self.stop_audio();
        self.player.playlist = tracks;
        self.player.current_track = Some(index);
        self.play_current();
    }

    /// Локальные треки, относящиеся к артисту.
    fn artist_matching_tracks(&self, artist: &str) -> Vec<Track> {
        self.local_tracks
            .iter()
            .filter(|track| artist_matches(&track.artist, artist))
            .cloned()
            .collect()
    }

    /// Полный список воспроизведения артиста: локальные + популярные онлайн.
    fn artist_playback_tracks(&self, artist: &str) -> Vec<Track> {
        let local = self.artist_matching_tracks(artist);
        let key = normalize_artist_token(artist);
        let mut tracks: Vec<Track> = local.clone();
        if let Some(data) = self.artist_online_cache.get(&key) {
            let mut seen: HashSet<String> = local.iter().map(track_identity).collect();
            for entry in combined_online_tracks(data) {
                if !seen.insert(track_identity(&entry.track)) {
                    continue;
                }
                if local.iter().any(|existing| same_song(existing, &entry.track)) {
                    continue;
                }
                tracks.push(entry.track);
            }
        }
        tracks
    }

    /// Запускает все треки артиста (локальные + онлайн).
    fn play_artist_all(&mut self, artist: &str) {
        let tracks = self.artist_playback_tracks(artist);
        if tracks.is_empty() {
            return;
        }
        self.stop_audio();
        self.playlist_playback_id = None;
        self.queue = tracks.clone();
        self.player.playlist = tracks;
        self.player.current_track = Some(0);
        self.play_current();
    }

    /// Запускает выбранный онлайн-трек на странице артиста.
    fn play_artist_online_tracks(&mut self, tracks: Vec<Track>, index: usize) {
        self.playlist_playback_id = None;
        self.play_track_from_vec(tracks, index);
    }

    /// Забирает события из аудио-потока (позиция, конец трека, ошибка).
    fn drain_audio_events(&mut self) {
        while let Some(event) = self.audio.poll_event() {
            match event {
                AudioEvent::Position(position) => {
                    if self.seeking {
                        continue;
                    }
                    let duration = self
                        .player
                        .current_track
                        .and_then(|index| self.player.playlist.get(index))
                        .map(|track| track.duration_secs)
                        .unwrap_or(0);
                    let position = if duration > 0 {
                        position.clamp(0.0, duration as f32)
                    } else {
                        position.max(0.0)
                    };
                    self.player.position_secs = position;
                }
                AudioEvent::Finished => {
                    // Автопереход выполняет фоновый вотчер (см. spawn_playback_watcher),
                    // поэтому UI здесь только фиксирует остановку текущего трека.
                    self.player.is_playing = false;
                    self.started = false;
                    self.current_audio_path = None;
                    if self.had_audio_error {
                        self.had_audio_error = false;
                    }
                }
                AudioEvent::Error(message) => {
                    // Показываем ошибку в баннере. При сбое запуска следом
                    // приходит Finished — его не считаем естественным завершением.
                    self.had_audio_error = true;
                    self.error = Some(message);
                }
            }
        }
    }

    /// Подтягивает актуальную позицию из аудио-потока (без Position-событий).
    fn sync_position_from_audio_status(&mut self) {
        if !self.player.is_playing || self.seeking {
            return;
        }
        let duration = self
            .current_track()
            .map(|track| track.duration_secs)
            .unwrap_or(0);
        let position = self.audio_status.latest_position();
        if !position.is_finite() {
            return;
        }
        let position = if duration > 0 {
            position.clamp(0.0, duration as f32)
        } else {
            position.max(0.0)
        };
        self.player.position_secs = position;
    }

    /// Обрабатывает команды системных медиа-кнопок (MPRIS).
    fn drain_media_commands(&mut self) {
        while let Some(command) = self.media_keys.try_recv_command() {
            match command {
                MediaCommand::Play => self.play_playback(),
                MediaCommand::Pause => self.pause_playback(),
                MediaCommand::Toggle => self.toggle_play(),
                MediaCommand::Next => self.skip(1),
                MediaCommand::Previous => self.skip(-1),
                MediaCommand::Stop => {
                    self.stop_audio();
                    self.player.is_playing = false;
                    self.player.position_secs = 0.0;
                    self.error = None;
                    self.media_keys.request_position_refresh();
                }
                MediaCommand::SeekTo(position) => self.seek_to(position),
                MediaCommand::SeekBy(delta) => {
                    let target = (self.player.position_secs + delta).max(0.0);
                    self.seek_to(target);
                }
            }
        }
    }

    /// Синхронизирует метаданные и статус с MPRIS только при изменениях
    /// и на редком тике (~раз в секунду), а не на каждом кадре.
    fn sync_media_state(&mut self) {
        if !self.media_keys.is_active() {
            return;
        }
        let now = Instant::now();
        let current = self.current_track().cloned();
        let track_key = current.as_ref().map(|track| {
            format!(
                "{}|{}|{}|{}",
                track_cover_key(track),
                track.title,
                track.artist,
                track.duration_secs
            )
        });
        let track_changed = self.media_last_track_key != track_key;
        let periodic = now.saturating_duration_since(self.media_last_sync)
            >= Duration::from_secs(1);
        if self.media_metadata_dirty || track_changed || periodic {
            let cache_dir = self.config.cache_dir();
            match current.as_ref() {
                Some(track) => {
                    let cover_path = media_keys::cover_path_for_track(&cache_dir, track);
                    let duration = (track.duration_secs > 0)
                        .then(|| Duration::from_secs(track.duration_secs as u64));
                    self.media_keys.set_metadata(
                        Some(track.title.as_str()),
                        Some(track.artist.as_str()),
                        duration,
                        cover_path.as_deref(),
                    );
                }
                None => self.media_keys.set_metadata(None, None, None, None),
            }
            if track_changed {
                self.media_keys.request_position_refresh();
            }
            self.media_last_track_key = track_key;
            self.media_metadata_dirty = false;
            self.media_last_sync = now;
        }

        let state = if self.player.is_playing {
            PlaybackState::Playing
        } else if self.started {
            PlaybackState::Paused
        } else {
            PlaybackState::Stopped
        };
        self.media_keys
            .set_playback(state, self.player.position_secs);
    }

    /// Рекурсивно сканирует папку, читает метаданные через lofty
    /// и добавляет новые аудиофайлы в библиотеку.
    fn add_folder(&mut self, folder: PathBuf) {
        if !self.config.local_folders.contains(&folder) {
            self.config.local_folders.push(folder.clone());
            self.persist_config();
        }

        let existing: HashSet<PathBuf> = self
            .local_tracks
            .iter()
            .filter_map(|track| match &track.source {
                TrackSource::Local(path) => Some(path.clone()),
                TrackSource::YouTube(_) | TrackSource::SoundCloud { .. } => None,
            })
            .collect();

        let mut found = Vec::new();
        for entry in WalkDir::new(&folder).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let extension = path
                .extension()
                .map(|ext| ext.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !matches!(extension.as_str(), "mp3" | "flac" | "ogg" | "wav") {
                continue;
            }
            if existing.contains(path) || found.iter().any(|track: &Track| {
                matches!(&track.source, TrackSource::Local(p) if p == path)
            }) {
                continue;
            }
            found.push(read_track(path, self.config.language));
        }

        let added = found.len();
        self.sync_tracks_to_db(&found);
        self.local_tracks.extend(found);
        if added == 0 {
            self.error = Some(
                i18n::tr(self.config.language)
                    .error_no_new_audio
                    .replace("{folder}", &folder.display().to_string()),
            );
        } else {
            self.error = None;
        }
    }

    fn toggle_right_panel(&mut self) {
        self.right_panel_open = !self.right_panel_open;
        self.right_panel_notice = None;
    }

    fn is_track_liked(&self, track: &Track) -> bool {
        let key = track_like_key(track);
        self.liked_tracks
            .iter()
            .any(|liked| track_like_key(liked) == key)
    }

    fn toggle_liked_track(&mut self, track: &Track) {
        let key = track_like_key(track);
        if let Some(index) = self
            .liked_tracks
            .iter()
            .position(|liked| track_like_key(liked) == key)
        {
            self.liked_tracks.remove(index);
        } else {
            self.liked_tracks.insert(0, track.clone());
        }
        if let Err(err) = storage::save_liked(&self.liked_tracks) {
            eprintln!("[nmb] не удалось сохранить избранное: {err}");
        }
    }

    fn hide_system_playlist(&mut self, system: SystemPlaylist) {
        match system {
            SystemPlaylist::Liked => self.config.show_liked_playlist = false,
            SystemPlaylist::Cached => self.config.show_cached_playlist = false,
        }
        if self.selected_playlist_id.as_deref() == Some(system.id()) {
            self.selected_playlist_id = None;
        }
        self.persist_config();
    }

    fn smart_playlist_count(&self, system: SystemPlaylist) -> usize {
        match system {
            SystemPlaylist::Liked => self.liked_tracks.len(),
            SystemPlaylist::Cached => self
                .cached_smart_tracks()
                .len(),
        }
    }

    fn cached_smart_tracks(&self) -> Vec<Track> {
        if let Some(db) = self.db.as_ref() {
            match db.cached_tracks() {
                Ok(tracks) => return tracks,
                Err(err) => eprintln!("[nmb][db] ошибка чтения кэшированных треков: {err}"),
            }
        }
        let cache_dir = self.config.cache_dir();
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |track: &Track| {
            if matches!(track.source, TrackSource::Local(_)) {
                return;
            }
            if !cache::is_track_cached(&cache_dir, track) {
                return;
            }
            if seen.insert(track_like_key(track)) {
                tracks.push(track.clone());
            }
        };
        for track in self
            .local_tracks
            .iter()
            .chain(self.history.iter())
            .chain(self.queue.iter())
            .chain(self.player.playlist.iter())
        {
            push(track);
        }
        for playlist in &self.playlists {
            for track in &playlist.tracks {
                push(track);
            }
        }
        tracks
    }

    fn smart_playlist_tracks(&self, system: SystemPlaylist) -> Vec<Track> {
        match system {
            SystemPlaylist::Liked => self.liked_tracks.clone(),
            SystemPlaylist::Cached => self.cached_smart_tracks(),
        }
    }

    fn play_system_playlist_from_start(&mut self, system: SystemPlaylist, shuffled: bool) {
        let mut tracks = self.smart_playlist_tracks(system);
        if tracks.is_empty() {
            return;
        }
        if shuffled {
            shuffle_tracks(&mut tracks);
        }
        self.stop_audio();
        self.playlist_playback_id = Some(system.id().to_owned());
        self.queue = tracks.clone();
        self.player.playlist = tracks;
        self.player.current_track = Some(0);
        self.play_current();
    }

    /// Сворачиваемая правая панель Now Playing.
    fn right_panel(&mut self, ctx: &egui::Context) {
        let theme = self.theme.clone();
        let target_width = if self.right_panel_open { 276.0 } else { 0.0 };
        let width = if animations_off(ctx) {
            target_width
        } else {
            anim_value(
                ctx,
                egui::Id::new("right_panel_width"),
                target_width,
                0.18,
            )
        };
        if width < 1.0 {
            return;
        }
        egui::SidePanel::right("right_drawer")
            .exact_width(width)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::none()
                    .fill(theme.bg_secondary)
                    .inner_margin(Margin::symmetric(12.0, 10.0)),
            )
            .show(ctx, |ui| {
                if theme.border_width > 0.0 {
                    let rect = ui.max_rect();
                    ui.painter().vline(
                        rect.left() + 0.5,
                        rect.y_range(),
                        theme.border_stroke(),
                    );
                }
                if width < 120.0 {
                    return;
                }
                let t = i18n::tr(self.config.language);
                let language = self.config.language;
                let mut close_clicked = false;
                let mut expand_clicked = false;
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 26.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(t.now_playing)
                                    .size(12.5)
                                    .strong()
                                    .color(theme.text_primary),
                            )
                            .selectable(false),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let close_button = Button::new(
                                RichText::new("×")
                                    .size(15.0)
                                    .color(theme.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_sized([24.0, 24.0], close_button)
                                .on_hover_text(t.close)
                                .clicked()
                            {
                                close_clicked = true;
                            }
                            let expand_button = Button::new(
                                RichText::new("⤢")
                                    .size(15.0)
                                    .color(theme.text_muted),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_sized([24.0, 24.0], expand_button)
                                .on_hover_text(t.expand)
                                .clicked()
                            {
                                expand_clicked = true;
                            }
                        });
                    },
                );
                if close_clicked {
                    self.right_panel_open = false;
                }
                if expand_clicked {
                    self.now_playing_open = true;
                    self.lyrics_copy_notice = None;
                }
                if theme.border_width > 0.0 {
                    let rect = ui.max_rect();
                    ui.painter().hline(
                        rect.x_range(),
                        ui.cursor().top(),
                        theme.border_stroke(),
                    );
                }
                ui.add_space(6.0);
                self.right_panel_now_playing_ui(ui, &theme, language, t);
            });
    }

    fn right_panel_now_playing_ui(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        language: Language,
        t: &i18n::Strings,
    ) {
        let track = self.current_track().cloned();
        let cover = self.current_cover.clone();
        let Some(track) = track else {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.add(
                    Label::new(
                        RichText::new(t.now_playing_none)
                            .size(13.0)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
                ui.add_space(4.0);
                ui.add(
                    Label::new(
                        RichText::new(t.select_track_hint)
                            .size(11.5)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
            });
            return;
        };
        let mut like_clicked = false;
        let mut save_clicked = false;
        let mut copy_clicked = false;
        let mut artist_clicked = false;
        let mut prev_clicked = false;
        let mut play_clicked = false;
        let mut next_clicked = false;
        let liked = self.is_track_liked(&track);

        ScrollArea::vertical()
            .id_salt("right_panel_now_playing_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(7.0, 5.0);
                let content_w = (ui.available_width() - 2.0).max(120.0);
                let side = content_w.clamp(120.0, 280.0);
                let (cover_rect, _) =
                    ui.allocate_exact_size(egui::vec2(side, side), Sense::hover());
                paint_cover_rect_rounding(
                    ui,
                    cover_rect,
                    cover.as_ref(),
                    theme,
                    &artist_initials(&track.artist),
                    (side * 0.18).clamp(20.0, 46.0),
                    Rounding::same(theme.radius_md()),
                );
                ui.add_space(4.0);

                let title_response = marquee_text(
                    ui,
                    &track.title,
                    17.0,
                    theme.text_primary,
                    content_w,
                    self.player.is_playing,
                    false,
                );
                if title_response.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let artist_response = ui.add(
                    Label::new(
                        RichText::new(&track.artist)
                            .size(13.5)
                            .color(theme.accent),
                    )
                    .selectable(false)
                    .truncate(),
                );
                let artist_click = artist_response.interact(Sense::click());
                if artist_click.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if artist_click.clicked() {
                    artist_clicked = true;
                }
                let source_label = match &track.source {
                    TrackSource::Local(_) => t.tab_local,
                    TrackSource::YouTube(_) => t.tab_youtube,
                    TrackSource::SoundCloud { .. } => t.tab_soundcloud,
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(content_w, 18.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(source_label)
                                    .size(11.5)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(format_time(track.duration_secs))
                                        .size(11.5)
                                        .color(theme.text_muted),
                                )
                                .selectable(false),
                            );
                        });
                    },
                );

                // FFT-спектр (cava-style) из текущего аудиопотока.
                draw_spectrum_bars(
                    ui,
                    theme,
                    t,
                    content_w,
                    52.0,
                    &self.spectrum_bars,
                    &self.spectrum_peaks,
                );

                let control_size = 36.0_f32;
                let control_gap = 8.0_f32;
                let controls_total = control_size * 3.0 + control_gap * 2.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(content_w, 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let pad = ((ui.available_width() - controls_total) * 0.5).max(0.0);
                        ui.add_space(pad);
                        ui.spacing_mut().item_spacing.x = control_gap;
                        let prev_hover = hover_anim_for_next(
                            ui,
                            ui.id().with("drawer_prev"),
                            egui::vec2(control_size, control_size),
                        );
                        if ui
                            .add_sized(
                                [control_size, control_size],
                                Button::new(
                                    RichText::new("⏮")
                                        .size(16.0)
                                        .color(theme.text_primary),
                                )
                                .fill(lerp_color(
                                    theme.surface,
                                    theme.hover(),
                                    prev_hover,
                                ))
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm())),
                            )
                            .on_hover_text(t.prev)
                            .clicked()
                        {
                            prev_clicked = true;
                        }
                        let play_hover = hover_anim_for_next(
                            ui,
                            ui.id().with("drawer_play"),
                            egui::vec2(control_size, control_size),
                        );
                        let play_glyph = if self.player.is_playing { "⏸" } else { "▶" };
                        if ui
                            .add_sized(
                                [control_size, control_size],
                                Button::new(
                                    RichText::new(play_glyph)
                                        .size(17.0)
                                        .color(Color32::WHITE),
                                )
                                .fill(lerp_color(
                                    theme.accent,
                                    theme.accent_hover,
                                    play_hover * 0.6,
                                ))
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm())),
                            )
                            .on_hover_text(t.play_pause_tooltip)
                            .clicked()
                        {
                            play_clicked = true;
                        }
                        let next_hover = hover_anim_for_next(
                            ui,
                            ui.id().with("drawer_next"),
                            egui::vec2(control_size, control_size),
                        );
                        if ui
                            .add_sized(
                                [control_size, control_size],
                                Button::new(
                                    RichText::new("⏭")
                                        .size(16.0)
                                        .color(theme.text_primary),
                                )
                                .fill(lerp_color(
                                    theme.surface,
                                    theme.hover(),
                                    next_hover,
                                ))
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm())),
                            )
                            .on_hover_text(t.next)
                            .clicked()
                        {
                            next_clicked = true;
                        }
                    },
                );

                let action_gap = 4.0_f32;
                let action_w =
                    ((content_w - action_gap * 2.0) / 3.0).max(40.0);
                let action_h = 28.0_f32;
                let like_label = if liked {
                    format!("♥ {}", t.like)
                } else {
                    format!("♡ {}", t.like)
                };
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(action_gap, action_gap);
                    ui.spacing_mut().button_padding = egui::vec2(2.0, 2.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = action_gap;
                        let like_hover = hover_anim_for_next(
                            ui,
                            ui.id().with("drawer_like"),
                            egui::vec2(action_w, action_h),
                        );
                        let save_hover = hover_anim_for_next(
                            ui,
                            ui.id().with("drawer_save"),
                            egui::vec2(action_w, action_h),
                        );
                        let copy_hover = hover_anim_for_next(
                            ui,
                            ui.id().with("drawer_copy"),
                            egui::vec2(action_w, action_h),
                        );
                        let like_fill = if liked {
                            lerp_color(theme.active(), theme.hover(), like_hover * 0.4)
                        } else {
                            lerp_color(theme.surface, theme.hover(), like_hover * 0.8)
                        };
                        let like_btn = Button::new(
                            RichText::new(like_label).size(10.5).color(if liked {
                                theme.accent
                            } else {
                                theme.text_primary
                            }),
                        )
                        .fill(like_fill)
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([action_w, action_h], like_btn).clicked() {
                            like_clicked = true;
                        }
                        let save_btn = Button::new(
                            RichText::new(t.save)
                                .size(10.5)
                                .color(theme.text_primary),
                        )
                        .fill(lerp_color(
                            theme.surface,
                            theme.hover(),
                            save_hover * 0.8,
                        ))
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([action_w, action_h], save_btn).clicked() {
                            save_clicked = true;
                        }
                        let copy_btn = Button::new(
                            RichText::new(t.copy_url)
                                .size(10.5)
                                .color(theme.text_primary),
                        )
                        .fill(lerp_color(
                            theme.surface,
                            theme.hover(),
                            copy_hover * 0.8,
                        ))
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([action_w, action_h], copy_btn).clicked() {
                            copy_clicked = true;
                        }
                    });
                });
                if let Some(notice) = self.right_panel_notice.clone() {
                    ui.add(
                        Label::new(
                            RichText::new(notice)
                                .size(11.5)
                                .color(theme.accent),
                        )
                        .selectable(false),
                    );
                }
                let _ = language;
            });

        if artist_clicked {
            self.open_artist(track.artist.clone(), ui.ctx());
        }
        if prev_clicked {
            self.skip(-1);
        }
        if play_clicked {
            self.toggle_play();
        }
        if next_clicked {
            self.skip(1);
        }
        if like_clicked {
            self.toggle_liked_track(&track);
        }
        if save_clicked {
            self.playlist_add_track = Some(track.clone());
        }
        if copy_clicked {
            let target = track_source_target(&track);
            if !target.is_empty() {
                ui.ctx().copy_text(target);
                self.right_panel_notice = Some(t.url_copied.to_owned());
            }
        }
    }

    /// Нижняя панель плеера: обложка, управление и громкость.
    fn bottom_player(&mut self, ctx: &egui::Context) {
        let theme = self.theme.clone();
        let t = i18n::tr(self.config.language);
        let current = self.current_track().cloned();
        let cover_texture = self.current_cover.clone();
        let duration_secs = current
            .as_ref()
            .map(|track| track.duration_secs)
            .unwrap_or(0);
        let (title, artist) = match current.as_ref() {
            Some(track) => (track.title.as_str(), track.artist.as_str()),
            None => (t.now_playing_none, t.select_track_hint),
        };

        egui::TopBottomPanel::bottom("bottom_player")
            .exact_height(76.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::none().fill(theme.bottom_bar()))
            .show(ctx, |ui| {
                if theme.border_width > 0.0 {
                    let panel_rect = ui.max_rect();
                    ui.painter().hline(
                        panel_rect.x_range(),
                        panel_rect.top() + 0.5,
                        theme.border_stroke(),
                    );
                }

                Frame::none()
                    .inner_margin(Margin::symmetric(16.0, 4.0))
                    .show(ui, |ui| {
                        ui.columns(3, |cols| {
                            // --- 1. Обложка и информация о треке ---
                            let info_col_w = cols[0].available_width();
                            let col_h = cols[0].available_height();
                            cols[0].allocate_ui_with_layout(
                                egui::vec2(info_col_w, col_h),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let cover_size = egui::vec2(44.0, 44.0);
                                    let (cover_rect, cover_response) =
                                        ui.allocate_exact_size(cover_size, Sense::click());
                                    paint_cover_rect(
                                        ui,
                                        cover_rect,
                                        cover_texture.as_ref(),
                                        &theme,
                                        "♪",
                                        18.0,
                                    );
                                    if cover_response.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    if cover_response.clicked() && current.is_some() {
                                        self.toggle_right_panel();
                                    }

                                    let text_w = (ui.available_width() - 2.0).max(60.0);
                                    let text_h = stacked_text_height(ui, 13.0, 11.0, 1.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(text_w, text_h),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.set_width(text_w);
                                            ui.spacing_mut().item_spacing.y = 1.0;
                                            let title_response = marquee_text(
                                                ui,
                                                title,
                                                13.0,
                                                theme.text_primary,
                                                text_w,
                                                self.player.is_playing,
                                                false,
                                            );
                                            if title_response.hovered() && current.is_some() {
                                                ui.ctx()
                                                    .set_cursor_icon(CursorIcon::PointingHand);
                                            }
                                            if title_response.clicked() && current.is_some() {
                                                self.toggle_right_panel();
                                            }
                                            let artist_response = ui.add(
                                                Label::new(
                                                    RichText::new(artist)
                                                        .size(11.0)
                                                        .color(theme.text_muted),
                                                )
                                                .selectable(false)
                                                .truncate(),
                                            );
                                            let artist_click =
                                                artist_response.interact(Sense::click());
                                            if artist_click.hovered() && current.is_some() {
                                                ui.ctx()
                                                    .set_cursor_icon(CursorIcon::PointingHand);
                                            }
                                            if artist_click.clicked() {
                                                if let Some(track) = current.as_ref() {
                                                    self.open_artist(
                                                        track.artist.clone(),
                                                        ui.ctx(),
                                                    );
                                                }
                                            }
                                        },
                                    );
                                },
                            );

                            // --- 2. Кнопки управления и прогресс ---
                            let controls_col_w = cols[1].available_width();
                            let controls_col_h = cols[1].available_height();
                            cols[1].allocate_ui_with_layout(
                                egui::vec2(controls_col_w, controls_col_h),
                                Layout::top_down(Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                                    ui.add_space(4.0);

                                    // Только Prev / Play-Pause / Next.
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(96.0, 32.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            let prev_hover = hover_anim_for_next(
                                                ui,
                                                ui.id().with("bp_prev"),
                                                egui::vec2(26.0, 26.0),
                                            );
                                            let prev = ui
                                                .add_sized(
                                                    [26.0, 26.0],
                                                    Button::new(
                                                        RichText::new("⏮")
                                                            .size(13.0)
                                                            .color(theme.text_primary),
                                                    )
                                                    .fill(lerp_color(
                                                        Color32::TRANSPARENT,
                                                        theme.hover(),
                                                        prev_hover,
                                                    ))
                                                    .stroke(Stroke::NONE)
                                                    .rounding(Rounding::same(theme.radius_sm())),
                                                )
                                                .on_hover_text(t.prev);
                                            if prev.clicked() {
                                                self.skip(-1);
                                            }

                                            let play_hover = hover_anim_for_next(
                                                ui,
                                                ui.id().with("bp_play"),
                                                egui::vec2(32.0, 32.0),
                                            );
                                            let play_glyph =
                                                if self.player.is_playing { "⏸" } else { "▶" };
                                            let play = ui
                                                .add_sized(
                                                    [32.0, 32.0],
                                                    Button::new(
                                                        RichText::new(play_glyph)
                                                            .size(15.0)
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(lerp_color(
                                                        theme.accent,
                                                        theme.accent_hover,
                                                        play_hover * 0.6,
                                                    ))
                                                    .stroke(Stroke::NONE)
                                                    .rounding(Rounding::same(theme.radius_sm())),
                                                )
                                                .on_hover_text(t.play_pause_tooltip);
                                            if play.clicked() {
                                                self.toggle_play();
                                            }

                                            let next_hover = hover_anim_for_next(
                                                ui,
                                                ui.id().with("bp_next"),
                                                egui::vec2(26.0, 26.0),
                                            );
                                            let next = ui
                                                .add_sized(
                                                    [26.0, 26.0],
                                                    Button::new(
                                                        RichText::new("⏭")
                                                            .size(13.0)
                                                            .color(theme.text_primary),
                                                    )
                                                    .fill(lerp_color(
                                                        Color32::TRANSPARENT,
                                                        theme.hover(),
                                                        next_hover,
                                                    ))
                                                    .stroke(Stroke::NONE)
                                                    .rounding(Rounding::same(theme.radius_sm())),
                                                )
                                                .on_hover_text(t.next);
                                            if next.clicked() {
                                                self.skip(1);
                                            }
                                        },
                                    );

                                    ui.add_space(4.0);

                                    let row_w = ui.available_width();
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(row_w, 24.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            let time_w = 34.0;
                                            let slider_w = (ui.available_width()
                                                - time_w * 2.0
                                                - 12.0)
                                                .max(60.0);

                                            let duration = duration_secs.max(1) as f32;
                                            let mut position =
                                                self.player.position_secs.clamp(0.0, duration);
                                            ui.add_sized(
                                                [time_w, 18.0],
                                                Label::new(
                                                    RichText::new(format_time(
                                                        self.player.position_secs as u32,
                                                    ))
                                                    .size(10.5)
                                                    .color(theme.text_muted),
                                                )
                                                .selectable(false),
                                            );
                                            let (response, changed) = seek_scrubber(
                                                ui,
                                                &theme,
                                                &mut position,
                                                duration,
                                                slider_w,
                                            );
                                            if response.dragged() || changed {
                                                if response.dragged() {
                                                    self.seeking = true;
                                                    self.player.position_secs = position;
                                                }
                                            }
                                            if response.drag_stopped() {
                                                self.seeking = false;
                                                self.seek_to(position);
                                            } else if changed && !response.dragged() {
                                                self.seeking = false;
                                                self.seek_to(position);
                                            }
                                            ui.add_sized(
                                                [time_w, 18.0],
                                                Label::new(
                                                    RichText::new(format_time(duration_secs))
                                                        .size(10.5)
                                                        .color(theme.text_muted),
                                                )
                                                .selectable(false),
                                            );
                                        },
                                    );
                                },
                            );

                            // --- 3. Громкость и кнопка правой панели ---
                            let volume_col_w = cols[2].available_width();
                            let volume_col_h = cols[2].available_height();
                            cols[2].allocate_ui_with_layout(
                                egui::vec2(volume_col_w, volume_col_h),
                                Layout::right_to_left(Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let drawer_active = self.right_panel_open;
                                    let drawer_button = Button::new(
                                        RichText::new("☰").size(14.0).color(if drawer_active {
                                            theme.accent
                                        } else {
                                            theme.text_primary
                                        }),
                                    )
                                    .fill(if drawer_active {
                                        theme.active()
                                    } else {
                                        theme.surface
                                    })
                                    .stroke(theme.border_stroke())
                                    .rounding(Rounding::same(theme.radius_sm()));
                                    if ui
                                        .add_sized([28.0, 28.0], drawer_button)
                                        .on_hover_text(t.now_playing)
                                        .clicked()
                                    {
                                        self.toggle_right_panel();
                                    }
                                    ui.add_space(10.0);

                                    let mut volume = self.player.volume;
                                    let (volume_response, volume_changed) = thin_scrubber(
                                        ui,
                                        &theme,
                                        &mut volume,
                                        0.0,
                                        1.0,
                                        82.0,
                                        20.0,
                                    );
                                    if volume_changed {
                                        self.set_volume(volume);
                                    }
                                    if volume_response.drag_stopped()
                                        || (volume_changed && !volume_response.dragged())
                                    {
                                        self.persist_config();
                                    }
                                    let icon = if self.player.volume <= 0.001 {
                                        "🔇"
                                    } else if self.player.volume < 0.5 {
                                        "🔉"
                                    } else {
                                        "🔊"
                                    };
                                    let icon_response = ui
                                        .add(
                                            Label::new(
                                                RichText::new(icon)
                                                    .size(15.0)
                                                    .color(theme.text_muted),
                                            )
                                            .selectable(false),
                                        )
                                        .interact(Sense::click())
                                        .on_hover_text(t.mute);
                                    if icon_response.clicked() {
                                        self.toggle_mute();
                                    }
                                },
                            );
                        });
                    });
            });
    }

    /// Левая боковая панель: логотип, вкладки и кнопка добавления папки.
    fn sidebar(&mut self, ctx: &egui::Context) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);

        egui::SidePanel::left("sidebar")
            .exact_width(172.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::none()
                    .fill(theme.bg_secondary)
                    .inner_margin(Margin::symmetric(9.0, 7.0)),
            )
            .show(ctx, |ui| {
                if theme.border_width > 0.0 {
                    let rect = ui.max_rect();
                    ui.painter().vline(
                        rect.right() + 0.5,
                        rect.y_range(),
                        theme.border_stroke(),
                    );
                }
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);

                ui.add_space(2.0);
                ui.add(
                    Label::new(
                        RichText::new("NMB")
                            .size(18.0)
                            .strong()
                            .color(theme.text_primary),
                    )
                    .selectable(false),
                );
                ui.add_space(10.0);
                let mut hide_system: Option<SystemPlaylist> = None;

                for tab in [
                    Tab::Home,
                    Tab::Library,
                    Tab::YouTube,
                    Tab::SoundCloud,
                    Tab::Queue,
                    Tab::Playlists,
                    Tab::History,
                    Tab::Settings,
                ] {
                    if !self.sidebar_tab_visible(tab) {
                        continue;
                    }
                    let label = tab.title_for(language);
                    let active = self.player.active_tab == tab;
                    let id = ui.id().with(("sidebar_tab", label));
                    let active_t = anim_bool(ui.ctx(), id.with("active"), active);
                    let hover_t = hover_anim_for_next(
                        ui,
                        id.with("hover"),
                        egui::vec2(ui.available_width(), 30.0),
                    );
                    let fill = lerp_color(
                        lerp_color(Color32::TRANSPARENT, theme.hover(), hover_t * 0.5),
                        theme.active(),
                        active_t,
                    );
                    let text_color =
                        lerp_color(theme.text_muted, theme.text_primary, active_t);
                    let button = Button::new(
                        RichText::new(label).size(12.5).color(text_color),
                    )
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));

                    let response = ui.add_sized([ui.available_width(), 30.0], button);
                    if response.clicked() {
                        self.switch_tab(tab);
                    }
                    ui.add_space(2.0);
                    if tab == Tab::Playlists {
                        for system in SystemPlaylist::all() {
                            if !system.visible(&self.config) {
                                continue;
                            }
                            let active = self.player.active_tab == Tab::Playlists
                                && self.selected_playlist_id.as_deref() == Some(system.id());
                            let id = ui.id().with(("sidebar_system_playlist", system.id()));
                            let active_t = anim_bool(ui.ctx(), id.with("active"), active);
                            let hover_t = hover_anim_for_next(
                                ui,
                                id.with("hover"),
                                egui::vec2(ui.available_width(), 24.0),
                            );
                            let fill = lerp_color(
                                lerp_color(Color32::TRANSPARENT, theme.hover(), hover_t * 0.5),
                                theme.active(),
                                active_t,
                            );
                            let text_color =
                                lerp_color(theme.text_muted, theme.text_primary, active_t);
                            let label = format!("  {} {}", system.glyph(), system.title(t));
                            let button = Button::new(
                                RichText::new(label).size(11.0).color(text_color),
                            )
                            .fill(fill)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            let response = ui.add_sized([ui.available_width(), 24.0], button);
                            if response.clicked() {
                                self.switch_tab(Tab::Playlists);
                                self.selected_playlist_id = Some(system.id().to_owned());
                                self.playlist_rename_input = None;
                                self.playlist_status = None;
                                self.playlist_open_started = Some(Instant::now());
                            }
                            response.context_menu(|ui| {
                                if menu_item(ui, &theme, t.hide) {
                                    hide_system = Some(system);
                                    ui.close_menu();
                                }
                            });
                        }
                        ui.add_space(2.0);
                    }
                }

                if let Some(system) = hide_system {
                    self.hide_system_playlist(system);
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);
                    let hover_t = hover_anim_for_next(
                        ui,
                        ui.id().with("add_folder"),
                        egui::vec2(ui.available_width(), 32.0),
                    );
                    let button = Button::new(
                        RichText::new(t.add_folder_button)
                            .size(12.5)
                            .color(Color32::WHITE),
                    )
                    .fill(lerp_color(
                        theme.accent,
                        theme.accent_hover,
                        hover_t * 0.6,
                    ))
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    let response = ui.add_sized([ui.available_width(), 32.0], button);
                    if response.clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.add_folder(folder);
                        }
                    }
                });
            });
    }

    /// Центральная область: заголовок вкладки, поиск и список треков.
    fn central(&mut self, ctx: &egui::Context) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(theme.bg_primary)
                    .inner_margin(Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                if self.active_artist.is_some() {
                    self.artist_page_ui(ui);
                    return;
                }
                if self.active_community_playlist.is_some() {
                    self.community_playlist_page_ui(ui);
                    return;
                }
                let tab = self.player.active_tab;
                let mut sidebar_toggle_clicked = false;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 26.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let collapsed = self.config.sidebar_collapsed;
                        let toggle_id = ui.id().with("sidebar_toggle");
                        let hover_t = hover_anim_for_next(
                            ui,
                            toggle_id.with("hover"),
                            egui::vec2(26.0, 24.0),
                        );
                        let expanded_t =
                            anim_bool(ui.ctx(), toggle_id.with("expanded"), !collapsed);
                        let fill = lerp_color(
                            lerp_color(theme.surface, theme.hover(), hover_t * 0.6),
                            theme.active(),
                            expanded_t * 0.85,
                        );
                        let icon_color =
                            lerp_color(theme.text_muted, theme.text_primary, expanded_t);
                        let toggle = Button::new(
                            RichText::new("☰").size(14.0).color(icon_color),
                        )
                        .fill(fill)
                        .stroke(theme.border_stroke())
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui
                            .add_sized([26.0, 24.0], toggle)
                            .on_hover_text(if collapsed {
                                t.expand_sidebar
                            } else {
                                t.collapse_sidebar
                            })
                            .clicked()
                        {
                            sidebar_toggle_clicked = true;
                        }
                        ui.add(
                            Label::new(
                                RichText::new(tab.title_for(language))
                                    .size(20.0)
                                    .strong()
                                    .color(theme.text_primary),
                            )
                            .selectable(false),
                        );
                    },
                );
                if sidebar_toggle_clicked {
                    self.config.sidebar_collapsed = !self.config.sidebar_collapsed;
                    self.persist_config();
                }
                ui.add_space(4.0);
                if theme.border_width > 0.0 {
                    let rect = ui.available_rect_before_wrap();
                    ui.painter().hline(
                        rect.x_range(),
                        ui.cursor().top() + 0.5,
                        theme.border_stroke(),
                    );
                }
                ui.add_space(8.0);

                // Баннер ошибки: длинный stderr не должен распирать ширину вкладки.
                if let Some(message) = self.error.clone() {
                    let mut close_error = false;
                    Frame::none()
                        .fill(theme.active())
                        .stroke(theme.border_stroke())
                        .rounding(Rounding::same(theme.radius_md()))
                        .inner_margin(Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
                            let max_width = ui.available_width().max(40.0);
                            ui.set_max_width(max_width);
                            ui.horizontal(|ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(t.error)
                                            .size(12.5)
                                            .strong()
                                            .color(theme.danger),
                                    )
                                    .selectable(false),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let close_button = Button::new(
                                        RichText::new("×")
                                            .size(14.0)
                                            .color(theme.text_muted),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(theme.radius_sm()));
                                    if ui
                                        .add_sized([24.0, 20.0], close_button)
                                        .on_hover_text(t.close)
                                        .clicked()
                                    {
                                        close_error = true;
                                    }
                                });
                            });
                            let summary = short_error_message(&message);
                            ui.add(
                                Label::new(
                                    RichText::new(summary)
                                        .size(12.5)
                                        .color(theme.text_primary),
                                )
                                .selectable(false)
                                .wrap(),
                            );
                            let first_line_chars = message
                                .lines()
                                .next()
                                .unwrap_or("")
                                .trim()
                                .chars()
                                .count();
                            let has_details =
                                message.lines().count() > 1 || first_line_chars > 140;
                            if has_details {
                                egui::CollapsingHeader::new(
                                    RichText::new(t.details)
                                        .size(12.0)
                                        .color(theme.text_muted),
                                )
                                .id_salt("error_banner_details")
                                .default_open(false)
                                .show(ui, |ui| {
                                    ui.set_max_width(ui.available_width().max(40.0));
                                    ScrollArea::vertical()
                                        .id_salt("error_banner_details_scroll")
                                        .max_height(180.0)
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.set_max_width(
                                                ui.available_width().max(40.0),
                                            );
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&message)
                                                        .size(11.5)
                                                        .color(theme.text_muted),
                                                )
                                                .selectable(false)
                                                .wrap(),
                                            );
                                        });
                                });
                            }
                        });
                    if close_error {
                        self.error = None;
                    }
                    ui.add_space(12.0);
                }

                if tab != Tab::Settings && !self.cache_progress.is_empty() {
                    let progress_theme = self.theme.clone();
                    if let Some(track_id) = cache_progress_rows_ui(
                        ui,
                        &progress_theme,
                        &self.cache_progress,
                    ) {
                        self.dismiss_cache_progress(&track_id);
                    }
                    ui.add_space(2.0);
                }
                if self.is_caching && tab != Tab::YouTube {
                    if let Some(status) = self.cache_status.clone() {
                        ui.add(
                            Label::new(
                                RichText::new(status)
                                    .size(13.0)
                                    .strong()
                                    .color(theme.accent),
                            )
                            .selectable(false),
                        );
                        ui.add_space(8.0);
                    }
                }
                if self.is_sc_caching && tab != Tab::SoundCloud {
                    if let Some(status) = self.sc_cache_status.clone() {
                        ui.add(
                            Label::new(
                                RichText::new(status)
                                    .size(13.0)
                                    .strong()
                                    .color(theme.accent),
                            )
                            .selectable(false),
                        );
                        ui.add_space(8.0);
                    }
                }

                match tab {
                    Tab::Library => self.library_tab_ui(ui),
                    Tab::Home => self.home_tab_ui(ui),
                    Tab::YouTube => self.youtube_tab_ui(ui),
                    Tab::SoundCloud => self.soundcloud_tab_ui(ui),
                    Tab::Queue => self.queue_tab_ui(ui),
                    Tab::Playlists => self.playlists_tab_ui(ui),
                    Tab::History => self.history_tab_ui(ui),
                    Tab::Settings => self.settings_tab_ui(ui),
                }
            });
    }

    /// Полноэкранный экран Now Playing.
    fn now_playing_overlay(&mut self, ctx: &egui::Context) {
        let theme = self.theme.clone();
        let t = i18n::tr(self.config.language);
        let cover_texture = self.current_cover.clone();
        let current = self.current_track().cloned();
        if self.lyrics_visible {
            self.ensure_now_playing_lyrics();
        }
        let lyrics_key = current.as_ref().map(lyrics::track_key);
        let lyrics_text: Option<String> = if self.lyrics_visible {
            lyrics_key
                .as_deref()
                .and_then(|key| self.lyrics_cache.get(key))
                .and_then(|entry| entry.as_ref())
                .filter(|text| !text.trim().is_empty())
                .cloned()
        } else {
            None
        };
        let lyrics_status: Option<&'static str> = if !self.lyrics_visible {
            None
        } else if lyrics_text.is_some() {
            None
        } else if let Some(key) = lyrics_key.as_deref() {
            if self.lyrics_loading_key.as_deref() == Some(key)
                || !self.lyrics_cache.contains_key(key)
            {
                Some(t.lyrics_loading)
            } else {
                Some(t.no_lyrics_found)
            }
        } else {
            None
        };
        let show_lyrics = self.lyrics_visible && lyrics_text.is_some();

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(theme.bg_primary)
                    .inner_margin(Margin::same(24.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);

                let mut close_requested = false;
                let mut back_requested = false;
                let mut lyrics_toggled = false;
                ui.horizontal(|ui| {
                    ui.add(
                        Label::new(
                            RichText::new(t.now_playing)
                                .size(22.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close_button = Button::new(
                            RichText::new("×").size(18.0).color(theme.text_muted),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(close_button).on_hover_text(t.close).clicked() {
                            close_requested = true;
                        }
                        let back_button = Button::new(
                            RichText::new(t.back).size(13.0).color(theme.text_muted),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(back_button).clicked() {
                            back_requested = true;
                        }
                        let toggle = ui.checkbox(
                            &mut self.lyrics_visible,
                            RichText::new(t.lyrics).size(13.0).color(theme.text_primary),
                        );
                        if toggle.changed() {
                            lyrics_toggled = true;
                        }
                    });
                });

                if close_requested || back_requested {
                    self.now_playing_open = false;
                    self.lyrics_copy_notice = None;
                }
                if lyrics_toggled {
                    self.lyrics_copy_notice = None;
                    if self.lyrics_visible {
                        self.ensure_now_playing_lyrics();
                    }
                }
                if let Some(status) = lyrics_status {
                    ui.add(
                        Label::new(
                            RichText::new(status)
                                .size(12.0)
                                .color(theme.text_muted),
                        )
                        .selectable(false),
                    );
                }
                if let Some(notice) = self.lyrics_copy_notice.clone() {
                    ui.add(
                        Label::new(
                            RichText::new(notice)
                                .size(12.0)
                                .color(theme.accent),
                        )
                        .selectable(false),
                    );
                }
                ui.add_space(10.0);

                let Some(track) = current.as_ref() else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0);
                        ui.add(
                            Label::new(
                                RichText::new(t.now_playing_none)
                                    .size(16.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                    });
                    return;
                };

                if show_lyrics {
                    let text = lyrics_text.clone().unwrap_or_default();
                    ui.columns(2, |cols| {
                        self.now_playing_track_panel(
                            &mut cols[0],
                            &theme,
                            t,
                            track,
                            cover_texture.as_ref(),
                        );
                        self.now_playing_lyrics_panel(&mut cols[1], &theme, t, &text);
                    });
                } else {
                    self.now_playing_track_panel(
                        ui,
                        &theme,
                        t,
                        track,
                        cover_texture.as_ref(),
                    );
                }
            });
    }

    /// Левая/центральная колонка Now Playing: квадратная обложка, инфо,
    /// Prev/Play-Pause/Next, скраббер позиции и компактная громкость.
    fn now_playing_track_panel(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        t: &i18n::Strings,
        track: &Track,
        cover: Option<&TextureHandle>,
    ) {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);

        // Квадратная обложка строго по центру, без широкой рамки на всю ширину.
        let available = ui.available_width().max(120.0);
        let max_side = ui.available_height().clamp(120.0, 360.0);
        let side = (available.min(max_side) * 0.78).clamp(120.0, 320.0);
        ui.horizontal(|ui| {
            let pad = ((ui.available_width() - side) * 0.5).max(0.0);
            ui.add_space(pad);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), Sense::hover());
            let placeholder = artist_initials(&track.artist);
            paint_cover_rect(
                ui,
                rect,
                cover,
                theme,
                &placeholder,
                (side * 0.18).clamp(24.0, 56.0),
            );
        });
        ui.add_space(10.0);

        ui.vertical_centered(|ui| {
            let marquee_w = ui.available_width().clamp(120.0, 520.0);
            let _ = marquee_text(
                ui,
                &track.title,
                20.0,
                theme.text_primary,
                marquee_w,
                self.player.is_playing,
                true,
            );
            let artist_response = ui.add(
                Label::new(
                    RichText::new(&track.artist)
                        .size(14.0)
                        .color(theme.accent),
                )
                .selectable(false),
            );
            let artist_click = artist_response.interact(Sense::click());
            if artist_click.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if artist_click.clicked() {
                let artist = track.artist.clone();
                self.open_artist(artist, ui.ctx());
            }
            let source_label = match &track.source {
                TrackSource::Local(_) => t.tab_local,
                TrackSource::YouTube(_) => t.tab_youtube,
                TrackSource::SoundCloud { .. } => t.tab_soundcloud,
            };
            ui.add(
                Label::new(
                    RichText::new(source_label)
                        .size(11.5)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        });
        ui.add_space(8.0);
        let spectrum_w = ui.available_width().clamp(200.0, 560.0);
        let spectrum_pad = ((ui.available_width() - spectrum_w) * 0.5).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(spectrum_pad);
            draw_spectrum_bars(
                ui,
                theme,
                t,
                spectrum_w,
                64.0,
                &self.spectrum_bars,
                &self.spectrum_peaks,
            );
        });
        ui.add_space(10.0);

        // Управление только Prev / Play-Pause / Next (без Stop и Repeat).
        let control_size = 36.0_f32;
        let control_gap = 8.0_f32;
        let controls_total = control_size * 3.0 + control_gap * 2.0;
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 40.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                let pad = ((ui.available_width() - controls_total) * 0.5).max(0.0);
                ui.add_space(pad);
                ui.spacing_mut().item_spacing.x = control_gap;
                let prev_hover = hover_anim_for_next(
                    ui,
                    ui.id().with("np_prev"),
                    egui::vec2(control_size, control_size),
                );
                let prev = ui
                    .add_sized(
                        [control_size, control_size],
                        Button::new(RichText::new("⏮").size(16.0).color(theme.text_primary))
                            .fill(lerp_color(theme.surface, theme.hover(), prev_hover))
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm())),
                    )
                    .on_hover_text(t.prev);
                if prev.clicked() {
                    self.skip(-1);
                }
                let play_hover = hover_anim_for_next(
                    ui,
                    ui.id().with("np_play"),
                    egui::vec2(control_size, control_size),
                );
                let play_glyph = if self.player.is_playing { "⏸" } else { "▶" };
                let play = ui
                    .add_sized(
                        [control_size, control_size],
                        Button::new(
                            RichText::new(play_glyph)
                                .size(17.0)
                                .color(Color32::WHITE),
                        )
                        .fill(lerp_color(
                            theme.accent,
                            theme.accent_hover,
                            play_hover * 0.6,
                        ))
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm())),
                    )
                    .on_hover_text(t.play_pause_tooltip);
                if play.clicked() {
                    self.toggle_play();
                }
                let next_hover = hover_anim_for_next(
                    ui,
                    ui.id().with("np_next"),
                    egui::vec2(control_size, control_size),
                );
                let next = ui
                    .add_sized(
                        [control_size, control_size],
                        Button::new(RichText::new("⏭").size(16.0).color(theme.text_primary))
                            .fill(lerp_color(theme.surface, theme.hover(), next_hover))
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm())),
                    )
                    .on_hover_text(t.next);
                if next.clicked() {
                    self.skip(1);
                }
            },
        );
        ui.add_space(12.0);

        // Скреббер позиции.
        let duration_secs = track.duration_secs;
        let duration = duration_secs.max(1) as f32;
        let mut position = self.player.position_secs.clamp(0.0, duration);
        let slider_w = (ui.available_width() * 0.72).clamp(160.0, 520.0);
        ui.horizontal(|ui| {
            let total = slider_w + 108.0;
            let pad = ((ui.available_width() - total) * 0.5).max(0.0);
            ui.add_space(pad);
            ui.add(
                Label::new(
                    RichText::new(format_time(self.player.position_secs as u32))
                        .size(12.0)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
            let (response, changed) =
                thin_scrubber(ui, theme, &mut position, 0.0, duration, slider_w, 20.0);
            if response.dragged() {
                self.seeking = true;
                self.player.position_secs = position;
            }
            if response.drag_stopped() {
                self.seeking = false;
                self.seek_to(position);
            } else if changed && !response.dragged() {
                self.seeking = false;
                self.seek_to(position);
            }
            ui.add(
                Label::new(
                    RichText::new(format_time(duration_secs))
                        .size(12.0)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        });
        ui.add_space(4.0);

        // Компактный слайдер громкости.
        ui.horizontal(|ui| {
            let total = 120.0 + 40.0 + 80.0;
            let pad = ((ui.available_width() - total) * 0.5).max(0.0);
            ui.add_space(pad);
            let icon = if self.player.volume <= 0.001 {
                "🔇"
            } else if self.player.volume < 0.5 {
                "🔉"
            } else {
                "🔊"
            };
            let icon_response = ui
                .add(
                    Label::new(
                        RichText::new(icon)
                            .size(15.0)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                )
                .interact(Sense::click())
                .on_hover_text(t.mute);
            if icon_response.clicked() {
                self.toggle_mute();
            }
            let mut volume = self.player.volume;
            let (response, changed) =
                thin_scrubber(ui, theme, &mut volume, 0.0, 1.0, 120.0, 18.0);
            if changed {
                self.set_volume(volume);
            }
            if response.drag_stopped() || (changed && !response.dragged()) {
                self.persist_config();
            }
            ui.add(
                Label::new(
                    RichText::new(t.volume)
                        .size(11.0)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        });
    }

    /// Правая колонка Lyrics: заголовок, копирование и прокручиваемый текст.
    fn now_playing_lyrics_panel(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        t: &i18n::Strings,
        text: &str,
    ) {
        Frame::none()
            .fill(theme.surface)
            .stroke(theme.border_stroke())
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::same(12.0))
            .show(ui, |ui| {
                ui.set_min_height(200.0);
                ui.horizontal(|ui| {
                    ui.add(
                        Label::new(
                            RichText::new(t.lyrics)
                                .size(15.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let copy_button = Button::new(
                            RichText::new(t.copy)
                                .size(12.0)
                                .color(theme.accent),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(copy_button).clicked() {
                            ui.ctx().copy_text(text.to_owned());
                            self.lyrics_copy_notice = Some(t.lyrics_copied.to_owned());
                        }
                    });
                });
                ui.separator();
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in text.lines() {
                            ui.add(
                                Label::new(
                                    RichText::new(line)
                                        .size(13.0)
                                        .color(theme.text_primary),
                                )
                                .wrap(),
                            );
                        }
                    });
            });
    }

    /// Экран внешнего плейлиста сообщества: ленивая загрузка треков и действия.
    fn community_playlist_page_ui(&mut self, ui: &mut egui::Ui) {
        let Some(playlist) = self.active_community_playlist.clone() else {
            return;
        };
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let loading = self.community_playlist_tracks_loading;
        let error = self.community_playlist_tracks_error.clone();
        let cache_dir = self.config.cache_dir();
        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let mut back_clicked = false;
        let mut retry_clicked = false;
        let mut play_all_clicked = false;
        let mut save_clicked = false;
        let playlist_saved = self.is_playlist_saved(&playlist);
        let mut actions = RowActions::default();
        let mut cover_loader = PlaylistCoverLoader {
            cache_dir: &cache_dir,
            art_cache: &self.art_cache,
            art_pending: &mut self.art_pending,
            art_req_tx: &self.art_req_tx,
            art_requests_this_frame: &mut self.art_requests_this_frame,
        };
        let covers = community_cover_textures(&playlist, &mut cover_loader);
        let tracks = &self.community_playlist_tracks;
        let count = playlist
            .track_count
            .or_else(|| (!tracks.is_empty()).then_some(tracks.len() as u64));

        ScrollArea::vertical()
            .id_salt("community_playlist_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                let back = Button::new(
                    RichText::new(t.back)
                        .size(13.0)
                        .color(theme.text_muted),
                )
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm()));
                if ui.add(back).clicked() {
                    back_clicked = true;
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let cover_size = 96.0_f32;
                    let (cover_rect, _) = ui.allocate_exact_size(
                        egui::vec2(cover_size, cover_size),
                        Sense::hover(),
                    );
                    paint_community_collage(
                        ui,
                        cover_rect,
                        &covers,
                        &theme,
                        &artist_initials(&playlist.title),
                    );
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        ui.add(
                            Label::new(
                                RichText::new(&playlist.title)
                                    .size(22.0)
                                    .strong()
                                    .color(theme.text_primary),
                            )
                            .selectable(false)
                            .truncate(),
                        );
                        let source_label = match playlist.source {
                            PlaylistSource::YouTube => t.tab_youtube,
                            PlaylistSource::SoundCloud => t.tab_soundcloud,
                        };
                        let mut meta = if playlist.author.trim().is_empty() {
                            source_label.to_owned()
                        } else {
                            format!("{} · {}", playlist.author.trim(), source_label)
                        };
                        if let Some(count) = count {
                            meta.push_str(&format!(
                                " · {}",
                                t.tracks_count.replace("{count}", &count.to_string())
                            ));
                        }
                        ui.add(
                            Label::new(
                                RichText::new(meta)
                                    .size(12.5)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let play_all_button = Button::new(
                                RichText::new(t.play_all)
                                    .size(13.0)
                                    .color(Color32::WHITE),
                            )
                            .fill(theme.accent)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_enabled(!tracks.is_empty(), play_all_button)
                                .clicked()
                            {
                                play_all_clicked = true;
                            }
                            let save_label = if playlist_saved {
                                t.saved
                            } else {
                                t.save_to_library
                            };
                            let save_color = if playlist_saved {
                                theme.text_muted
                            } else {
                                theme.text_primary
                            };
                            let save_button = Button::new(
                                RichText::new(save_label).size(13.0).color(save_color),
                            )
                            .fill(theme.surface)
                            .stroke(theme.border_stroke())
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_enabled(!playlist_saved, save_button)
                                .clicked()
                            {
                                save_clicked = true;
                            }
                        });
                    });
                });
                ui.add_space(4.0);

                if loading && tracks.is_empty() {
                    ui.add(
                        Label::new(
                            RichText::new(t.loading_online_tracks)
                                .size(13.0)
                                .color(theme.text_muted),
                        )
                        .selectable(false),
                    );
                } else if let Some(message) = error.as_deref().filter(|_| tracks.is_empty()) {
                    ui.horizontal(|ui| {
                        ui.add(
                            Label::new(
                                RichText::new(short_error_message(message))
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                        let retry = Button::new(
                            RichText::new(t.retry)
                                .size(12.5)
                                .color(theme.accent),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(retry).clicked() {
                            retry_clicked = true;
                        }
                    });
                } else if tracks.is_empty() {
                    empty_state(ui, t.playlist_empty);
                } else {
                    ui.separator();
                    ui.add_space(4.0);
                    actions = render_track_list_rows(
                        ui,
                        &theme,
                        language,
                        &mut cover_loader,
                        tracks,
                        current_source.as_ref(),
                        is_playing,
                    );
                }
            });

        if save_clicked {
            self.save_external_playlist(&playlist);
        }
        if back_clicked {
            self.active_community_playlist = None;
            return;
        }
        if retry_clicked {
            self.load_community_playlist_tracks(&playlist, true);
            return;
        }
        if play_all_clicked {
            let tracks = self.community_playlist_tracks.clone();
            if !tracks.is_empty() {
                self.playlist_playback_id = None;
                self.play_track_from_vec(tracks, 0);
            }
            return;
        }
        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = self.community_playlist_tracks.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.playlist_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self.community_playlist_tracks.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = self.community_playlist_tracks.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.queue {
            if let Some(track) = self.community_playlist_tracks.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.queue_status = Some(t.status_added_to_queue.to_owned());
            }
        } else if let Some(index) = actions.play {
            let tracks = self.community_playlist_tracks.clone();
            self.playlist_playback_id = None;
            self.play_track_from_vec(tracks, index);
        }
    }

    /// Страница артиста: шапка, фильтр источников, локальные и онлайн-треки.
    fn artist_page_ui(&mut self, ui: &mut egui::Ui) {
        let Some(artist) = self.active_artist.clone() else {
            return;
        };
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let artist_key = normalize_artist_token(&artist);

        self.ensure_artist_online(&artist, ui.ctx());

        let local_tracks = self.artist_matching_tracks(&artist);
        let playable_tracks = self.artist_playback_tracks(&artist);
        let online_data = self.artist_online_cache.get(&artist_key).cloned();
        let online_loading = self.artist_online_pending.contains(&artist_key);
        let online_error = self.artist_online_error.clone();
        let source_filter = self.artist_source_filter;
        let all_online = online_data
            .as_ref()
            .map(combined_online_tracks)
            .unwrap_or_default();
        let filtered_online: Vec<ArtistOnlineTrack> = match source_filter {
            ArtistSourceFilter::All => all_online,
            ArtistSourceFilter::SoundCloud => online_data
                .as_ref()
                .map(|data| data.soundcloud.clone())
                .unwrap_or_default(),
            ArtistSourceFilter::YouTube => online_data
                .as_ref()
                .map(|data| data.youtube.clone())
                .unwrap_or_default(),
            ArtistSourceFilter::Library => Vec::new(),
        };
        let online_in_library: Vec<bool> = filtered_online
            .iter()
            .map(|entry| track_in_library(&entry.track, &self.local_tracks))
            .collect();

        let mut artist_cover = None;
        if let Some(track) = playable_tracks.first() {
            artist_cover = self.ensure_art_loaded(track, covers::COVER_THUMB_SIZE);
        }
        let mut online_covers: Vec<Option<TextureHandle>> =
            Vec::with_capacity(filtered_online.len());
        for entry in &filtered_online {
            online_covers
                .push(self.ensure_art_loaded(&entry.track, covers::COVER_THUMB_SIZE));
        }

        let total_secs: u64 = playable_tracks
            .iter()
            .map(|track| track.duration_secs as u64)
            .sum();
        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let status = self.artist_status.clone();

        let mut back_clicked = false;
        let mut play_all_clicked = false;
        let mut retry_clicked = false;
        let mut new_filter: Option<ArtistSourceFilter> = None;
        let mut local_actions = RowActions::default();
        let mut online_actions = RowActions::default();

        ScrollArea::vertical()
            .id_salt("artist_page_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                ui.horizontal(|ui| {
                    let back = Button::new(
                        RichText::new(t.back)
                            .size(13.0)
                            .color(theme.text_muted),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(back).clicked() {
                        back_clicked = true;
                    }
                    ui.add(
                        Label::new(
                            RichText::new(t.artist)
                                .size(12.5)
                                .strong()
                                .color(theme.text_muted),
                        )
                        .selectable(false),
                    );
                    ui.add_space(12.0);
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (filter, label) in [
                        (ArtistSourceFilter::All, t.all),
                        (ArtistSourceFilter::Library, t.library),
                        (ArtistSourceFilter::SoundCloud, t.tab_soundcloud),
                        (ArtistSourceFilter::YouTube, t.tab_youtube),
                    ] {
                        if filter_chip(ui, &theme, label, source_filter == filter) {
                            new_filter = Some(filter);
                        }
                    }
                });
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    let cover_size = 104.0;
                    let (cover_rect, _) = ui.allocate_exact_size(
                        egui::vec2(cover_size, cover_size),
                        Sense::hover(),
                    );
                    paint_cover_rect(
                        ui,
                        cover_rect,
                        artist_cover.as_ref(),
                        &theme,
                        &artist_initials(&artist),
                        40.0,
                    );
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                        ui.add(
                            Label::new(
                                RichText::new(&artist)
                                    .size(28.0)
                                    .strong()
                                    .color(theme.text_primary),
                            )
                            .selectable(false)
                            .truncate(),
                        );
                        let count = t
                            .tracks_count
                            .replace("{count}", &playable_tracks.len().to_string());
                        let stats = format!("{count} · {}", format_total_duration(total_secs));
                        ui.add(
                            Label::new(
                                RichText::new(stats)
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                        let play_all_button = Button::new(
                            RichText::new(t.play_all)
                                .size(13.0)
                                .color(Color32::WHITE),
                        )
                        .fill(theme.accent)
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui
                            .add_enabled(!playable_tracks.is_empty(), play_all_button)
                            .clicked()
                        {
                            play_all_clicked = true;
                        }
                    });
                });

                if let Some(status) = status.as_deref() {
                    ui.add_space(4.0);
                    ui.add(
                        Label::new(
                            RichText::new(status)
                                .size(12.5)
                                .color(theme.text_muted),
                        )
                        .selectable(false),
                    );
                }

                let show_library = matches!(
                    source_filter,
                    ArtistSourceFilter::All | ArtistSourceFilter::Library
                );
                let show_popular = source_filter != ArtistSourceFilter::Library;

                if show_library {
                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new(t.in_library)
                                .size(16.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    if local_tracks.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(t.playlist_empty)
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                        local_actions = render_track_rows(
                            ui,
                            &theme,
                            language,
                            &cache_dir,
                            &local_tracks,
                            current_source.as_ref(),
                            is_playing,
                        );
                    }
                }

                if show_popular {
                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.add(
                        Label::new(
                            RichText::new(t.popular)
                                .size(16.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    if filtered_online.is_empty() {
                        if online_loading {
                            ui.add(
                                Label::new(
                                    RichText::new(t.loading_online_tracks)
                                        .size(13.0)
                                        .color(theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else {
                            let message = online_error
                                .as_deref()
                                .unwrap_or(t.no_online_tracks);
                            ui.horizontal(|ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(message)
                                            .size(13.0)
                                            .color(theme.text_muted),
                                    )
                                    .selectable(false),
                                );
                                if online_error.is_some() {
                                    let retry = Button::new(
                                        RichText::new(t.retry)
                                            .size(12.5)
                                            .color(theme.accent),
                                    )
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(theme.radius_sm()));
                                    if ui.add(retry).clicked() {
                                        retry_clicked = true;
                                    }
                                }
                            });
                        }
                    } else {
                        online_actions = render_online_artist_rows(
                            ui,
                            &theme,
                            language,
                            &filtered_online,
                            &online_covers,
                            &online_in_library,
                            current_source.as_ref(),
                            is_playing,
                        );
                        if online_loading {
                            ui.add(
                                Label::new(
                                    RichText::new(t.loading_online_tracks)
                                        .size(12.0)
                                        .color(theme.text_muted),
                                )
                                .selectable(false),
                            );
                        }
                    }
                }
            });

        if back_clicked {
            self.active_artist = None;
            self.artist_status = None;
            self.artist_online_error = None;
            return;
        }
        if let Some(filter) = new_filter {
            self.artist_source_filter = filter;
            return;
        }
        if retry_clicked {
            self.retry_artist_online(&artist, ui.ctx());
            return;
        }
        if let Some(next_artist) = local_actions.artist {
            self.open_artist(next_artist, ui.ctx());
            return;
        }
        if let Some(next_artist) = online_actions.artist {
            self.open_artist(next_artist, ui.ctx());
            return;
        }
        if play_all_clicked {
            self.play_artist_all(&artist);
            return;
        }
        if let Some(index) = local_actions.remove_from_cache {
            if let Some(track) = local_tracks.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.artist_status = Some(status);
            }
        } else if let Some(index) = local_actions.add_to_playlist {
            if let Some(track) = local_tracks.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = local_actions.like {
            if let Some(track) = local_tracks.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = local_actions.queue {
            if let Some(track) = local_tracks.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.queue_status = Some(t.status_added_to_queue.to_owned());
            }
        } else if let Some(index) = local_actions.play {
            self.select_track_from(TrackList::Artist, index);
        }
        if let Some(index) = online_actions.add_to_playlist {
            if let Some(entry) = filtered_online.get(index) {
                self.playlist_add_track = Some(entry.track.clone());
            }
        } else if let Some(index) = online_actions.play {
            let tracks: Vec<Track> = filtered_online
                .iter()
                .map(|entry| entry.track.clone())
                .collect();
            self.play_artist_online_tracks(tracks, index);
        }
    }

    fn library_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        tab_search_input(
            ui,
            &theme,
            &mut self.search_query,
            Tab::Library.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::Library,
        );
        ui.add_space(8.0);

        // Категории поиска: All / Tracks / Artists / Playlists.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (category, label) in [
                (SearchCategory::All, t.all),
                (SearchCategory::Tracks, t.tracks),
                (SearchCategory::Artists, t.artists),
                (SearchCategory::Playlists, t.playlists),
            ] {
                if filter_chip(ui, &theme, label, self.search_category == category) {
                    self.search_category = category;
                }
            }
        });
        ui.add_space(14.0);

        if self.local_tracks.is_empty() && self.playlists.is_empty() {
            if self.is_scanning_local {
                empty_state(ui, t.scanning_folders);
            } else {
                empty_state(ui, t.no_folder_selected);
            }
            return;
        }

        let query = normalize_search_query(&self.search_query);
        let category = self.search_category;

        let mut scored_tracks: Vec<(i32, Track)> = self
            .local_tracks
            .iter()
            .filter_map(|track| {
                let score = if query.is_empty() {
                    0
                } else {
                    rank_track(track, &query)
                };
                (query.is_empty() || score > 0).then(|| (score, track.clone()))
            })
            .collect();
        if !query.is_empty() {
            scored_tracks.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.title.to_lowercase().cmp(&b.1.title.to_lowercase()))
            });
        }
        let display_tracks: Vec<Track> = scored_tracks
            .into_iter()
            .map(|(_, track)| track)
            .collect();

        let mut scored_artists: Vec<(i32, String)> = Vec::new();
        let mut seen_artists = HashSet::new();
        for track in &self.local_tracks {
            let name = track.artist.trim();
            if name.is_empty() {
                continue;
            }
            let key = normalize_artist_token(name);
            let score = if query.is_empty() {
                0
            } else {
                rank_name(name, &query)
            };
            if (query.is_empty() || score > 0) && seen_artists.insert(key) {
                scored_artists.push((score, name.to_owned()));
            }
        }
        if !query.is_empty() {
            scored_artists.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            });
        }
        let display_artists: Vec<String> =
            scored_artists.into_iter().map(|(_, name)| name).collect();

        let mut scored_playlists: Vec<(i32, String, String, usize)> = self
            .playlists
            .iter()
            .filter_map(|playlist| {
                let score = if query.is_empty() {
                    0
                } else {
                    rank_name(&playlist.name, &query)
                };
                (query.is_empty() || score > 0).then(|| {
                    (
                        score,
                        playlist.id.clone(),
                        playlist.name.clone(),
                        playlist.tracks.len(),
                    )
                })
            })
            .collect();
        for system in SystemPlaylist::all() {
            if !system.visible(&self.config) {
                continue;
            }
            let name = system.title(t);
            let score = if query.is_empty() {
                0
            } else {
                rank_name(name, &query)
            };
            if query.is_empty() || score > 0 {
                scored_playlists.push((
                    score,
                    system.id().to_owned(),
                    name.to_owned(),
                    self.smart_playlist_count(system),
                ));
            }
        }
        if !query.is_empty() {
            scored_playlists.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
            });
        }
        let display_playlists: Vec<(String, String, usize)> = scored_playlists
            .into_iter()
            .map(|(_, id, name, count)| (id, name, count))
            .collect();

        let show_tracks = matches!(category, SearchCategory::All | SearchCategory::Tracks);
        let show_artists = matches!(category, SearchCategory::All | SearchCategory::Artists);
        let show_playlists = matches!(category, SearchCategory::All | SearchCategory::Playlists);

        let current_source = self.current_track().map(|track| track.source.clone());
        let cache_dir = self.config.cache_dir();
        let is_playing = self.player.is_playing;
        let mut actions = RowActions::default();
        let mut clicked_artist: Option<String> = None;
        let mut clicked_playlist: Option<String> = None;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                if show_tracks {
                    ui.add(
                        Label::new(
                            RichText::new(t.tracks)
                                .size(16.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    if display_tracks.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(t.nothing_found)
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                        actions = render_track_rows(
                            ui,
                            &theme,
                            language,
                            &cache_dir,
                            &display_tracks,
                            current_source.as_ref(),
                            is_playing,
                        );
                    }
                    ui.add_space(10.0);
                }
                if show_artists {
                    ui.add(
                        Label::new(
                            RichText::new(t.artists)
                                .size(16.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    if display_artists.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(t.nothing_found)
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for name in &display_artists {
                                let button = Button::new(
                                    RichText::new(name)
                                        .size(13.0)
                                        .color(theme.text_primary),
                                )
                                .fill(theme.surface)
                                .stroke(theme.border_stroke())
                                .rounding(Rounding::same(theme.radius_sm()));
                                if ui
                                    .add(button)
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    clicked_artist = Some(name.clone());
                                }
                            }
                        });
                    }
                    ui.add_space(10.0);
                }
                if show_playlists {
                    ui.add(
                        Label::new(
                            RichText::new(t.playlists)
                                .size(16.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(4.0);
                    if display_playlists.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(t.nothing_found)
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                        for (id, name, count) in &display_playlists {
                            let count_label = t
                                .tracks_count
                                .replace("{count}", &count.to_string());
                            let label = format!("{name} · {count_label}");
                            let button = Button::new(
                                RichText::new(label)
                                    .size(13.0)
                                    .color(theme.text_primary),
                            )
                            .fill(theme.surface)
                            .stroke(theme.border_stroke())
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_sized([ui.available_width(), 34.0], button)
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .clicked()
                            {
                                clicked_playlist = Some(id.clone());
                            }
                        }
                    }
                    ui.add_space(10.0);
                }
            });

        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(artist) = clicked_artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(playlist_id) = clicked_playlist {
            self.switch_tab(Tab::Playlists);
            self.selected_playlist_id = Some(playlist_id);
            self.playlist_rename_input = None;
            self.playlist_open_started = Some(Instant::now());
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = display_tracks.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.cache_action_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = display_tracks.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = display_tracks.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.queue {
            if let Some(track) = display_tracks.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.queue_status = Some(t.status_added_to_queue.to_owned());
            }
        } else if let Some(index) = actions.play {
            if query.is_empty() {
                self.select_track_from(TrackList::Local, index);
            } else {
                self.play_track_from_vec(display_tracks, index);
            }
        }
    }

    fn youtube_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let response = tab_search_input(
            ui,
            &theme,
            &mut self.yt_input,
            Tab::YouTube.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::YouTube,
        );
        let submitted = response.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if response.changed() {
            self.yt_search_request_id = self.yt_search_request_id.wrapping_add(1);
            self.is_searching = false;
            if self.yt_input.trim().is_empty() {
                self.yt_search_deadline = None;
            } else {
                let delay = Duration::from_millis(450);
                self.yt_search_deadline = Some(Instant::now() + delay);
                ui.ctx().request_repaint_after(delay);
            }
        }
        ui.add_space(8.0);

        let mut search_clicked = false;
        let mut clear_cache_clicked = false;
        ui.horizontal(|ui| {
            let button = Button::new(RichText::new(t.search).size(13.5).color(Color32::WHITE))
                .fill(theme.accent)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(button).clicked() {
                search_clicked = true;
            }

            let clear_button = Button::new(
                RichText::new(t.clear_youtube_cache)
                    .size(12.5)
                    .color(theme.text_muted),
            )
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(clear_button).clicked() {
                clear_cache_clicked = true;
            }

            let status = if self.is_searching {
                Some(t.status_searching.to_owned())
            } else if self.is_caching {
                Some(t.status_caching.to_owned())
            } else {
                self.yt_status.clone()
            };
            if let Some(status) = status.filter(|text| !text.is_empty()) {
                ui.add(
                    Label::new(RichText::new(status).size(13.0).color(theme.text_muted))
                        .selectable(false),
                );
            }
        });

        if clear_cache_clicked {
            let cache_dir = self.config.youtube_cache_dir();
            match youtube::clear_cache(&cache_dir) {
                Ok(()) => {
                    let _ = youtube::enforce_cache_limit(
                        &cache_dir,
                        self.config.max_cache_mb.saturating_mul(1024 * 1024),
                    );
                    self.yt_status = Some(t.status_youtube_cache_cleared.to_owned());
                    self.refresh_cache_stats();
                }
                Err(err) => {
                    self.yt_status = Some(
                        t.status_cache_clear_failed.replace("{error}", &err),
                    );
                }
            }
        }
        if search_clicked || submitted {
            self.start_yt_search();
        }
        ui.add_space(12.0);

        if self.yt_results.is_empty() && self.yt_related.is_empty() {
            if !self.is_searching {
                empty_state(ui, t.empty_youtube_prompt);
            }
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let mut results_actions = RowActions::default();
        let mut related_actions = RowActions::default();
        let yt_results = &self.yt_results;
        let yt_related = &self.yt_related;
        let mut cover_loader = PlaylistCoverLoader {
            cache_dir: &cache_dir,
            art_cache: &self.art_cache,
            art_pending: &mut self.art_pending,
            art_req_tx: &self.art_req_tx,
            art_requests_this_frame: &mut self.art_requests_this_frame,
        };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                if !yt_results.is_empty() {
                    results_actions = render_track_list_rows(
                        ui,
                        &theme,
                        language,
                        &mut cover_loader,
                        yt_results,
                        current_source.as_ref(),
                        is_playing,
                    );
                }
                if !yt_related.is_empty() {
                    ui.add_space(12.0);
                    ui.add(
                        Label::new(
                            RichText::new(t.similar)
                                .size(16.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(6.0);
                    related_actions = render_track_list_rows(
                        ui,
                        &theme,
                        language,
                        &mut cover_loader,
                        yt_related,
                        current_source.as_ref(),
                        is_playing,
                    );
                }
            });

        if let Some(artist) = results_actions.artist.or(related_actions.artist) {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = results_actions.remove_from_cache {
            if let Some(track) = self.yt_results.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.yt_status = Some(status);
            }
        } else if let Some(index) = related_actions.remove_from_cache {
            if let Some(track) = self.yt_related.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.yt_status = Some(status);
            }
        } else if let Some(index) = results_actions.add_to_playlist {
            if let Some(track) = self.yt_results.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = related_actions.add_to_playlist {
            if let Some(track) = self.yt_related.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = results_actions.queue {
            if let Some(track) = self.yt_results.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.yt_status = Some(t.status_added_to_queue.to_owned());
            }
        } else if let Some(index) = related_actions.queue {
            if let Some(track) = self.yt_related.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.yt_status = Some(t.status_added_to_queue.to_owned());
            }
        } else if let Some(index) = results_actions.like {
            if let Some(track) = self.yt_results.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = related_actions.like {
            if let Some(track) = self.yt_related.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = results_actions.play {
            self.select_track_from(TrackList::Youtube, index);
            let video_id = self.yt_results.get(index).and_then(|track| match &track.source {
                TrackSource::YouTube(id) => Some(id.clone()),
                TrackSource::Local(_) | TrackSource::SoundCloud { .. } => None,
            });
            if let Some(video_id) = video_id {
                self.yt_selected = Some(video_id.clone());
                self.start_yt_related(video_id);
            }
        } else if let Some(index) = related_actions.play {
            self.select_track_from(TrackList::YoutubeRelated, index);
        }
    }

    fn soundcloud_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let response = tab_search_input(
            ui,
            &theme,
            &mut self.sc_input,
            Tab::SoundCloud.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::SoundCloud,
        );
        let submitted = response.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if response.changed() {
            self.sc_search_request_id = self.sc_search_request_id.wrapping_add(1);
            self.sc_searching = false;
            if self.sc_input.trim().is_empty() {
                self.sc_search_deadline = None;
            } else {
                let delay = Duration::from_millis(450);
                self.sc_search_deadline = Some(Instant::now() + delay);
                ui.ctx().request_repaint_after(delay);
            }
        }
        ui.add_space(8.0);

        let mut search_clicked = false;
        ui.horizontal(|ui| {
            let button = Button::new(RichText::new(t.search).size(13.5).color(Color32::WHITE))
                .fill(theme.accent)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(button).clicked() {
                search_clicked = true;
            }

            let status = if self.sc_searching {
                Some(t.status_searching.to_owned())
            } else if self.is_sc_caching {
                Some(t.status_caching.to_owned())
            } else {
                self.sc_status.clone()
            };
            if let Some(status) = status.filter(|text| !text.is_empty()) {
                ui.add(
                    Label::new(RichText::new(status).size(13.0).color(theme.text_muted))
                        .selectable(false),
                );
            }
        });

        if search_clicked || submitted {
            self.start_sc_search();
        }
        ui.add_space(12.0);

        if self.sc_results.is_empty() {
            if !self.sc_searching {
                empty_state(ui, t.empty_youtube_prompt);
            }
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        let sc_results = &self.sc_results;
        let mut cover_loader = PlaylistCoverLoader {
            cache_dir: &cache_dir,
            art_cache: &self.art_cache,
            art_pending: &mut self.art_pending,
            art_req_tx: &self.art_req_tx,
            art_requests_this_frame: &mut self.art_requests_this_frame,
        };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                actions = render_soundcloud_rows(
                    ui,
                    &theme,
                    language,
                    &mut cover_loader,
                    sc_results,
                    current_source.as_ref(),
                    is_playing,
                );
            });

        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = self.sc_results.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.sc_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self.sc_results.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = self.sc_results.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.play {
            self.select_track_from(TrackList::SoundCloud, index);
        } else if let Some(index) = actions.queue {
            if let Some(track) = self.sc_results.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.queue_status = Some(t.status_added_to_queue.to_owned());
            }
        }
    }

    /// Артисты-сиды для рекомендаций Home: текущий/последний SoundCloud
    /// и недавние/любимые артисты из истории и очереди.
    fn home_recommendation_seeds(&self) -> Vec<String> {
        let mut seeds = Vec::new();
        let mut seen = HashSet::new();
        if let Some(track) = self.current_track() {
            if matches!(track.source, TrackSource::SoundCloud { .. }) {
                push_unique_seed(&mut seeds, &mut seen, &track.artist);
            }
        }
        for track in self.history.iter().rev() {
            if matches!(track.source, TrackSource::SoundCloud { .. }) {
                push_unique_seed(&mut seeds, &mut seen, &track.artist);
                if seeds.len() >= 3 {
                    break;
                }
            }
        }
        if seeds.len() < 3 {
            for track in self.history.iter().rev() {
                push_unique_seed(&mut seeds, &mut seen, &track.artist);
                if seeds.len() >= 3 {
                    break;
                }
            }
        }
        if seeds.len() < 3 {
            for track in &self.queue {
                if matches!(track.source, TrackSource::SoundCloud { .. }) {
                    push_unique_seed(&mut seeds, &mut seen, &track.artist);
                    if seeds.len() >= 3 {
                        break;
                    }
                }
            }
        }
        seeds.truncate(3);
        seeds
    }

    /// Нормализованные ключи `artist|title` из библиотеки/очереди для исключения.
    fn home_exclusion_keys(&self) -> HashSet<String> {
        let mut keys = HashSet::new();
        for track in &self.local_tracks {
            keys.insert(soundcloud::track_dedup_key(track));
        }
        for track in &self.queue {
            keys.insert(soundcloud::track_dedup_key(track));
        }
        if let Some(track) = self.current_track() {
            keys.insert(soundcloud::track_dedup_key(track));
        }
        keys
    }

    fn home_youtube_video_seed(&self) -> Option<String> {
        let yt_id = |track: &Track| -> Option<String> {
            match &track.source {
                TrackSource::YouTube(id) if !id.trim().is_empty() => Some(id.clone()),
                _ => None,
            }
        };
        if let Some(track) = self.current_track() {
            if let Some(id) = yt_id(track) {
                return Some(id);
            }
        }
        for track in self.history.iter().rev() {
            if let Some(id) = yt_id(track) {
                return Some(id);
            }
        }
        for track in self.queue.iter().rev() {
            if let Some(id) = yt_id(track) {
                return Some(id);
            }
        }
        None
    }

    fn home_youtube_artist_seeds(&self) -> Vec<String> {
        let mut counts: HashMap<String, (usize, String)> = HashMap::new();
        {
            let mut add = |artist: &str| {
                let trimmed = artist.trim();
                if trimmed.is_empty() {
                    return;
                }
                let key = normalize_artist_token(trimmed);
                let entry = counts
                    .entry(key)
                    .or_insert_with(|| (0, trimmed.to_owned()));
                entry.0 += 1;
            };
            for track in self.history.iter().rev().take(50) {
                add(&track.artist);
            }
            for track in &self.queue {
                add(&track.artist);
            }
        }
        let mut artists: Vec<(usize, String)> = counts.into_values().collect();
        artists.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        artists.into_iter().take(2).map(|(_, name)| name).collect()
    }

    fn start_home_youtube_recommendations(&mut self, force: bool) {
        if self.home_yt_recs_loading && !force {
            return;
        }
        self.home_yt_recs_request_id = self.home_yt_recs_request_id.wrapping_add(1);
        let request_id = self.home_yt_recs_request_id;
        self.home_yt_recs_loading = true;
        self.home_yt_recs_error = None;
        let video_id = self.home_youtube_video_seed();
        let seeds = self.home_youtube_artist_seeds();
        let excluded = self.home_exclusion_keys();
        let cookies = self.yt_cookies();
        let tx = self.home_yt_recs_tx.clone();
        let repaint = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let result = youtube::recommendations(
                video_id.as_deref(),
                &seeds,
                &excluded,
                &cookies,
                MAX_SEARCH_RESULTS,
                force,
            );
            let _ = tx.send((request_id, result));
            repaint.request_repaint();
        });
        self.egui_ctx.request_repaint();
    }

    fn dispatch_home_row_actions(
        &mut self,
        ctx: &egui::Context,
        actions: RowActions,
        list: HomeListKind,
    ) {
        let has_action = actions.artist.is_some()
            || actions.remove_from_cache.is_some()
            || actions.add_to_playlist.is_some()
            || actions.like.is_some()
            || actions.play.is_some()
            || actions.queue.is_some();
        if matches!(list, HomeListKind::Search) && has_action {
            let query = self.home_input.clone();
            self.record_search_history(&query);
        }
        if let Some(artist) = actions.artist {
            self.open_artist(artist, ctx);
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = self.home_track_at(list, index) {
                let status = self.remove_cached_track(&track);
                self.home_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self.home_track_at(list, index) {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = self.home_track_at(list, index) {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.play {
            let tracks = match list {
                HomeListKind::SoundCloudRecs => self.home_recommendations.clone(),
                HomeListKind::YouTubeRecs => self.home_yt_recommendations.clone(),
                HomeListKind::Search => self.home_search_tracks(),
                HomeListKind::ListenAgain => self.home_listen_again.clone(),
                HomeListKind::LongTimeNoSee => self.home_long_time_no_see.clone(),
            };
            self.play_track_from_vec(tracks, index);
        } else if let Some(index) = actions.queue {
            if let Some(track) = self.home_track_at(list, index) {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.queue_status = Some(
                    i18n::tr(self.config.language)
                        .status_added_to_queue
                        .to_owned(),
                );
            }
        }
    }

    fn home_track_at(&self, list: HomeListKind, index: usize) -> Option<Track> {
        match list {
            HomeListKind::SoundCloudRecs => self.home_recommendations.get(index).cloned(),
            HomeListKind::YouTubeRecs => self.home_yt_recommendations.get(index).cloned(),
            HomeListKind::Search => {
                let tracks = self.home_search_tracks();
                tracks.get(index).cloned()
            }
            HomeListKind::ListenAgain => self.home_listen_again.get(index).cloned(),
            HomeListKind::LongTimeNoSee => self.home_long_time_no_see.get(index).cloned(),
        }
    }

    fn start_home_recommendations(&mut self, force: bool) {
        if self.home_recs_loading && !force {
            return;
        }
        self.home_recs_loaded = true;
        self.home_recs_request_id = self.home_recs_request_id.wrapping_add(1);
        let request_id = self.home_recs_request_id;
        self.home_recs_loading = true;
        self.home_recs_error = None;
        let seeds = self.home_recommendation_seeds();
        let excluded = self.home_exclusion_keys();
        let tx = self.home_recs_tx.clone();
        let repaint = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let result =
                soundcloud::recommendations(&seeds, &excluded, MAX_SEARCH_RESULTS, force);
            let _ = tx.send((request_id, result));
            repaint.request_repaint();
        });
        self.egui_ctx.request_repaint();
    }

    /// Лениво обновляет SQLite-полки Home только при смене фильтра или после проигрывания.
    fn ensure_home_shelves(&mut self) {
        let filter = self.config.home_source_filter;
        if self.home_shelves_filter == Some(filter)
            && self.home_shelves_revision == self.home_history_revision
        {
            return;
        }
        self.home_shelves_filter = Some(filter);
        self.home_shelves_revision = self.home_history_revision;
        let (listen_again, long_time_no_see) = if let Some(db) = self.db.as_ref() {
            let source = match filter {
                HomeSourceFilter::All => None,
                HomeSourceFilter::Local => Some("local"),
                HomeSourceFilter::YouTube => Some(db::SOURCE_YOUTUBE),
                HomeSourceFilter::SoundCloud => Some(db::SOURCE_SOUNDCLOUD),
            };
            let listen_again = match db.listen_again_tracks(source, HOME_SHELF_LIMIT) {
                Ok(tracks) => tracks,
                Err(err) => {
                    eprintln!("[nmb][db] ошибка чтения Listen Again: {err}");
                    Vec::new()
                }
            };
            let cutoff = db::unix_now().saturating_sub(HOME_SHELF_LONG_AGO_SECS);
            let long_time_no_see =
                match db.long_time_no_see_tracks(source, cutoff, HOME_SHELF_LIMIT) {
                    Ok(tracks) => tracks,
                    Err(err) => {
                        eprintln!("[nmb][db] ошибка чтения Long Time No See: {err}");
                        Vec::new()
                    }
                };
            (listen_again, long_time_no_see)
        } else {
            (Vec::new(), Vec::new())
        };
        self.home_listen_again = listen_again;
        self.home_long_time_no_see = long_time_no_see;
    }

    fn community_seed_artists(&self) -> Vec<String> {
        let mut artists = Vec::new();
        let mut seen = HashSet::new();
        if let Some(db) = self.db.as_ref() {
            match db.top_artists(5) {
                Ok(top) => {
                    for artist in top {
                        push_community_seed_artist(&mut artists, &mut seen, &artist);
                        if artists.len() >= 5 {
                            break;
                        }
                    }
                }
                Err(err) => eprintln!("[nmb][db] ошибка чтения топ-артистов: {err}"),
            }
        }
        for track in self.liked_tracks.iter().rev() {
            if artists.len() >= 5 {
                break;
            }
            push_community_seed_artist(&mut artists, &mut seen, &track.artist);
        }
        for track in self.history.iter().rev() {
            if artists.len() >= 5 {
                break;
            }
            push_community_seed_artist(&mut artists, &mut seen, &track.artist);
        }
        artists.truncate(5);
        artists
    }

    fn community_search_queries(&self) -> Vec<String> {
        let artists = self.community_seed_artists();
        if !artists.is_empty() {
            return artists
                .into_iter()
                .enumerate()
                .map(|(index, artist)| {
                    if index % 2 == 0 {
                        format!("{artist} playlist")
                    } else {
                        format!("{artist} mix")
                    }
                })
                .collect();
        }
        let mut titles = Vec::new();
        let mut seen = HashSet::new();
        for track in self
            .liked_tracks
            .iter()
            .rev()
            .chain(self.history.iter().rev())
        {
            if titles.len() >= 5 {
                break;
            }
            let title = track.title.trim();
            if title.is_empty() {
                continue;
            }
            let key = title.to_lowercase();
            if seen.insert(key) {
                titles.push(title.to_owned());
            }
        }
        if titles.is_empty() {
            return vec![COMMUNITY_FALLBACK_QUERY.to_owned()];
        }
        titles
            .into_iter()
            .map(|title| format!("{title} playlist"))
            .collect()
    }

    fn start_community_playlists(&mut self, force: bool) {
        if self.community_playlists_loading && !force {
            return;
        }
        self.community_playlists_request_id =
            self.community_playlists_request_id.wrapping_add(1);
        let request_id = self.community_playlists_request_id;
        self.community_playlists_loading = true;
        self.community_playlists_error = None;
        let queries = self.community_search_queries();
        let cookies = self.yt_cookies();
        let tx = self.community_playlists_tx.clone();
        let repaint = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let mut combined = Vec::new();
            let mut errors = Vec::new();
            match youtube::community_playlists(&queries, COMMUNITY_FETCH_LIMIT, &cookies) {
                Ok(playlists) => combined.extend(playlists),
                Err(err) => errors.push(err),
            }
            match soundcloud::community_playlists(&queries, COMMUNITY_FETCH_LIMIT) {
                Ok(playlists) => combined.extend(playlists),
                Err(err) => errors.push(err),
            }
            let result = if combined.is_empty() && !errors.is_empty() {
                Err(errors.join(" | "))
            } else {
                Ok(combined)
            };
            let _ = tx.send((request_id, result));
            repaint.request_repaint();
        });
        self.egui_ctx.request_repaint();
    }

    fn ensure_community_playlists(&mut self) {
        if !self.community_playlists_loaded && !self.community_playlists_loading {
            self.start_community_playlists(false);
        }
    }

    fn drain_community_playlists(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((request_id, result)) = self.community_playlists_rx.try_recv() {
            if request_id != self.community_playlists_request_id {
                continue;
            }
            received = true;
            self.community_playlists_loading = false;
            self.community_playlists_loaded = true;
            match result {
                Ok(playlists) => {
                    self.community_playlists =
                        dedupe_and_shuffle_community_playlists(playlists);
                    self.community_playlists_error = None;
                }
                Err(err) => {
                    self.community_playlists_error = Some(err);
                }
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    fn visible_community_playlists(&self) -> Vec<CommunityPlaylist> {
        let filter = self.config.home_source_filter;
        match filter {
            HomeSourceFilter::Local => Vec::new(),
            HomeSourceFilter::All => self
                .community_playlists
                .iter()
                .take(COMMUNITY_SHELF_LIMIT)
                .cloned()
                .collect(),
            HomeSourceFilter::YouTube => self
                .community_playlists
                .iter()
                .filter(|playlist| playlist.source == PlaylistSource::YouTube)
                .take(COMMUNITY_SHELF_LIMIT)
                .cloned()
                .collect(),
            HomeSourceFilter::SoundCloud => self
                .community_playlists
                .iter()
                .filter(|playlist| playlist.source == PlaylistSource::SoundCloud)
                .take(COMMUNITY_SHELF_LIMIT)
                .cloned()
                .collect(),
        }
    }

    fn open_search_playlist(&mut self, playlist: SearchPlaylist, ctx: &egui::Context) {
        match playlist {
            SearchPlaylist::Community(playlist) => {
                self.open_community_playlist(playlist, ctx);
            }
            SearchPlaylist::Local { id, .. } => {
                self.active_community_playlist = None;
                self.switch_tab(Tab::Playlists);
                self.selected_playlist_id = Some(id);
                self.playlist_rename_input = None;
                self.playlist_status = None;
                self.playlist_open_started = Some(Instant::now());
                ctx.request_repaint();
            }
        }
    }

    fn is_playlist_saved(&self, playlist: &CommunityPlaylist) -> bool {
        let marker = external_playlist_marker(playlist);
        self.playlists
            .iter()
            .any(|saved| saved.description == marker)
    }

    fn save_external_playlist(&mut self, playlist: &CommunityPlaylist) {
        if self.is_playlist_saved(playlist) {
            return;
        }
        let key = community_playlist_key(playlist);
        let loaded_tracks = if self.community_playlist_tracks_key.as_deref() == Some(key.as_str()) {
            self.community_playlist_tracks.clone()
        } else {
            Vec::new()
        };
        let title = playlist.title.trim();
        let name = if title.is_empty() {
            i18n::tr(self.config.language).playlists.to_owned()
        } else {
            title.to_owned()
        };
        let id = self.new_playlist_id();
        self.playlists.push(Playlist {
            id: id.clone(),
            name,
            tracks: loaded_tracks.clone(),
            description: external_playlist_marker(playlist),
            cover_path: playlist.cover_urls.first().cloned(),
        });
        self.save_playlists();
        if loaded_tracks.is_empty() {
            self.fetch_saved_external_playlist_tracks(&id, playlist);
        }
        self.egui_ctx.request_repaint();
    }

    fn fetch_saved_external_playlist_tracks(
        &mut self,
        playlist_id: &str,
        playlist: &CommunityPlaylist,
    ) {
        let playlist_id = playlist_id.to_owned();
        let url = playlist.url.clone();
        let source = playlist.source;
        let cookies = self.yt_cookies();
        let tx = self.saved_external_playlist_tracks_tx.clone();
        let repaint = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let result = match source {
                PlaylistSource::YouTube => youtube::fetch_playlist_tracks(
                    &url,
                    COMMUNITY_PLAYLIST_TRACK_LIMIT,
                    &cookies,
                ),
                PlaylistSource::SoundCloud => {
                    soundcloud::fetch_playlist_tracks(&url, COMMUNITY_PLAYLIST_TRACK_LIMIT)
                }
            };
            let _ = tx.send((playlist_id, result));
            repaint.request_repaint();
        });
    }

    fn drain_saved_external_playlist_tracks(&mut self, ctx: &egui::Context) {
        let mut changed = false;
        while let Ok((playlist_id, result)) = self.saved_external_playlist_tracks_rx.try_recv() {
            match result {
                Ok(tracks) if !tracks.is_empty() => {
                    if let Some(playlist) = self
                        .playlists
                        .iter_mut()
                        .find(|playlist| playlist.id == playlist_id)
                    {
                        if playlist.tracks.is_empty() {
                            playlist.tracks = tracks;
                            changed = true;
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    eprintln!("[nmb][playlist] не удалось догрузить треки: {err}");
                }
            }
        }
        if changed {
            self.save_playlists();
            ctx.request_repaint();
        }
    }

    fn open_community_playlist(&mut self, playlist: CommunityPlaylist, ctx: &egui::Context) {
        let key = community_playlist_key(&playlist);
        let changed = self.community_playlist_tracks_key.as_deref() != Some(key.as_str());
        self.active_community_playlist = Some(playlist.clone());
        self.active_artist = None;
        self.now_playing_open = false;
        self.lyrics_copy_notice = None;
        if changed {
            self.community_playlist_tracks.clear();
            self.community_playlist_tracks_error = None;
            self.community_playlist_tracks_loading = false;
            self.community_playlist_tracks_key = Some(key);
        }
        self.load_community_playlist_tracks(&playlist, false);
        ctx.request_repaint();
    }

    fn load_community_playlist_tracks(&mut self, playlist: &CommunityPlaylist, force: bool) {
        let key = community_playlist_key(playlist);
        if self.community_playlist_tracks_key.as_deref() != Some(key.as_str()) {
            self.community_playlist_tracks_key = Some(key);
            self.community_playlist_tracks.clear();
            self.community_playlist_tracks_error = None;
            self.community_playlist_tracks_loading = false;
        }
        if self.community_playlist_tracks_loading {
            return;
        }
        if !force
            && (!self.community_playlist_tracks.is_empty()
                || self.community_playlist_tracks_error.is_some())
        {
            return;
        }
        if force {
            self.community_playlist_tracks.clear();
        }
        self.community_playlist_tracks_request_id =
            self.community_playlist_tracks_request_id.wrapping_add(1);
        let request_id = self.community_playlist_tracks_request_id;
        self.community_playlist_tracks_loading = true;
        self.community_playlist_tracks_error = None;
        let url = playlist.url.clone();
        let source = playlist.source;
        let cookies = self.yt_cookies();
        let tx = self.community_playlist_tracks_tx.clone();
        let repaint = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let result = match source {
                PlaylistSource::YouTube => youtube::fetch_playlist_tracks(
                    &url,
                    COMMUNITY_PLAYLIST_TRACK_LIMIT,
                    &cookies,
                ),
                PlaylistSource::SoundCloud => {
                    soundcloud::fetch_playlist_tracks(&url, COMMUNITY_PLAYLIST_TRACK_LIMIT)
                }
            };
            let _ = tx.send((request_id, result));
            repaint.request_repaint();
        });
        self.egui_ctx.request_repaint();
    }

    fn drain_community_playlist_tracks(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((request_id, result)) = self.community_playlist_tracks_rx.try_recv() {
            if request_id != self.community_playlist_tracks_request_id {
                continue;
            }
            received = true;
            self.community_playlist_tracks_loading = false;
            match result {
                Ok(tracks) => {
                    self.community_playlist_tracks = tracks;
                    self.community_playlist_tracks_error = None;
                }
                Err(err) => {
                    self.community_playlist_tracks_error = Some(err);
                }
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    fn reset_home_search(&mut self) {
        self.home_search_request_id = self.home_search_request_id.wrapping_add(1);
        self.home_search_deadline = None;
        self.home_sc_searching = false;
        self.home_yt_searching = false;
        self.home_searching = false;
        self.home_sc_error = None;
        self.home_yt_error = None;
        self.home_sc_fetched_for = None;
        self.home_yt_fetched_for = None;
        self.home_yt_playlists_searching = false;
        self.home_yt_playlists_fetched_for = None;
        self.home_sc_results.clear();
        self.home_yt_results.clear();
        self.home_yt_playlists.clear();
        self.home_results.clear();
        self.home_status = None;
    }

    fn start_home_search(&mut self, force_refresh: bool) {
        let query = self.home_input.trim().to_owned();
        if query.is_empty() {
            self.home_status = Some(
                i18n::tr(self.config.language)
                    .status_empty_query
                    .to_owned(),
            );
            return;
        }
        self.home_search_deadline = None;
        self.home_search_request_id = self.home_search_request_id.wrapping_add(1);
        self.home_sc_results.clear();
        self.home_yt_results.clear();
        self.home_yt_playlists.clear();
        self.home_results.clear();
        self.home_sc_error = None;
        self.home_yt_error = None;
        self.home_sc_searching = false;
        self.home_yt_searching = false;
        self.home_yt_playlists_searching = false;
        self.home_sc_fetched_for = None;
        self.home_yt_fetched_for = None;
        self.home_yt_playlists_fetched_for = None;
        self.home_status = None;
        self.ensure_home_search_sources(force_refresh);
    }

    /// Запускает (или берёт из LRU-кэша) онлайн-поиск для нужных источников
    /// текущей категории. Повторные переключения фильтров/категорий не дёргают
    /// yt-dlp, пока запись в кэше свежая.
    fn ensure_home_search_sources(&mut self, force_refresh: bool) {
        let query = normalize_search_query(&self.home_input);
        if query.is_empty() {
            self.home_searching = false;
            return;
        }
        let lang = self.config.language;
        let request_id = self.home_search_request_id;
        let now = Instant::now();
        let source_filter = self.config.home_source_filter;
        let need_sc = matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::SoundCloud
        );
        let need_yt = matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::YouTube
        );

        if need_sc && self.home_sc_fetched_for != Some(request_id) {
            if !force_refresh {
                if let Some(tracks) = self.get_cached_online_search(SEARCH_SOURCE_SC, &query, now)
                {
                    self.home_sc_results = tracks;
                    self.home_sc_error = None;
                    self.home_sc_searching = false;
                    self.home_sc_fetched_for = Some(request_id);
                }
            }
            if self.home_sc_fetched_for != Some(request_id) {
                self.home_sc_results.clear();
                self.home_sc_error = None;
                self.home_sc_searching = true;
                self.home_sc_fetched_for = Some(request_id);
                if !youtube::is_yt_dlp_available() {
                    self.home_sc_searching = false;
                    self.home_sc_error = Some(i18n::tr(lang).status_ytdlp_missing.to_owned());
                } else {
                    let search_query = self.home_input.trim().to_owned();
                    let tx = self.home_search_tx.clone();
                    let repaint = self.egui_ctx.clone();
                    std::thread::spawn(move || {
                        let result =
                            soundcloud::search_tracks(search_query, MAX_SEARCH_RESULTS);
                        let _ = tx.send((request_id, result));
                        repaint.request_repaint();
                    });
                    self.egui_ctx.request_repaint();
                }
            }
        }

        if need_yt && self.home_yt_fetched_for != Some(request_id) {
            if !force_refresh {
                if let Some(tracks) = self.get_cached_online_search(SEARCH_SOURCE_YT, &query, now)
                {
                    self.home_yt_results = tracks;
                    self.home_yt_error = None;
                    self.home_yt_searching = false;
                    self.home_yt_fetched_for = Some(request_id);
                }
            }
            if self.home_yt_fetched_for != Some(request_id) {
                self.home_yt_results.clear();
                self.home_yt_error = None;
                self.home_yt_searching = true;
                self.home_yt_fetched_for = Some(request_id);
                if !youtube::is_yt_dlp_available() {
                    self.home_yt_searching = false;
                    self.home_yt_error = Some(i18n::tr(lang).status_ytdlp_missing.to_owned());
                } else {
                    let search_query = self.home_input.trim().to_owned();
                    let cookies = self.yt_cookies();
                    let tx = self.home_yt_search_tx.clone();
                    let repaint = self.egui_ctx.clone();
                    std::thread::spawn(move || {
                        let result = youtube::search_tracks(
                            search_query,
                            MAX_SEARCH_RESULTS,
                            &cookies,
                        );
                        let _ = tx.send((request_id, result));
                        repaint.request_repaint();
                    });
                    self.egui_ctx.request_repaint();
                }
            }
        }

        if need_yt && self.home_yt_playlists_fetched_for != Some(request_id) {
            self.home_yt_playlists.clear();
            self.home_yt_playlists_searching = false;
            self.home_yt_playlists_fetched_for = Some(request_id);
            if youtube::is_yt_dlp_available() {
                self.home_yt_playlists_searching = true;
                let search_query = self.home_input.trim().to_owned();
                let cookies = self.yt_cookies();
                let tx = self.home_yt_playlists_tx.clone();
                let repaint = self.egui_ctx.clone();
                std::thread::spawn(move || {
                    let result = youtube::search_playlists(
                        &search_query,
                        SEARCH_PLAYLIST_FETCH_LIMIT,
                        &cookies,
                    );
                    let _ = tx.send((request_id, result));
                    repaint.request_repaint();
                });
                self.egui_ctx.request_repaint();
            }
        }

        self.home_searching =
            self.home_sc_searching || self.home_yt_searching || self.home_yt_playlists_searching;
    }

    fn online_source_key(source: u8) -> &'static str {
        if source == SEARCH_SOURCE_SC {
            db::SOURCE_SOUNDCLOUD
        } else {
            db::SOURCE_YOUTUBE
        }
    }

    fn get_cached_online_search(
        &mut self,
        source: u8,
        query: &str,
        now: Instant,
    ) -> Option<Vec<Track>> {
        if let Some(db) = self.db.as_ref() {
            match db.get_search_cache(Self::online_source_key(source), query, db::unix_now()) {
                Ok(cached) => return cached,
                Err(err) => eprintln!("[nmb][db] ошибка чтения кэша поиска: {err}"),
            }
        }
        self.search_online_cache.get(source, query, now)
    }

    fn put_cached_online_search(&mut self, source: u8, query: &str, tracks: &[Track]) {
        if let Some(db) = self.db.as_ref() {
            match db.put_search_cache(
                Self::online_source_key(source),
                query,
                tracks,
                db::unix_now(),
            ) {
                Ok(()) => return,
                Err(err) => eprintln!("[nmb][db] ошибка записи кэша поиска: {err}"),
            }
        }
        self.search_online_cache
            .put(source, query, tracks.to_vec(), Instant::now());
    }

    fn search_history_entries(&self) -> Vec<String> {
        if let Some(db) = self.db.as_ref() {
            match db.search_history() {
                Ok(history) => return history,
                Err(err) => eprintln!("[nmb][db] ошибка чтения истории поиска: {err}"),
            }
        }
        self.config.search_history.clone()
    }

    fn record_search_history(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        if let Some(db) = self.db.as_ref() {
            if let Err(err) = db.record_search_history(query, db::unix_now()) {
                eprintln!("[nmb][db] ошибка записи истории поиска: {err}");
            } else {
                return;
            }
        }
        let lower = query.to_lowercase();
        self.config
            .search_history
            .retain(|existing| existing.to_lowercase() != lower);
        self.config.search_history.insert(0, query.to_owned());
        self.config.search_history.truncate(MAX_SEARCH_HISTORY);
        self.persist_config();
    }

    fn remove_search_history_at(&mut self, index: usize) {
        let entries = self.search_history_entries();
        let Some(query) = entries.get(index).cloned() else {
            return;
        };
        if let Some(db) = self.db.as_ref() {
            if let Err(err) = db.delete_search_history(&query) {
                eprintln!("[nmb][db] ошибка удаления истории поиска: {err}");
            } else {
                return;
            }
        }
        let lower = query.to_lowercase();
        self.config
            .search_history
            .retain(|existing| existing.to_lowercase() != lower);
        self.persist_config();
    }

    fn clear_search_history(&mut self) {
        if let Some(db) = self.db.as_ref() {
            if let Err(err) = db.clear_search_history() {
                eprintln!("[nmb][db] ошибка очистки истории поиска: {err}");
            } else {
                return;
            }
        }
        if !self.config.search_history.is_empty() {
            self.config.search_history.clear();
            self.persist_config();
        }
    }

    fn sync_tracks_to_db(&self, tracks: &[Track]) {
        let Some(db) = self.db.as_ref() else {
            return;
        };
        if tracks.is_empty() {
            return;
        }
        let cache_dir = self.config.cache_dir();
        if let Err(err) = db.upsert_tracks(tracks, &cache_dir) {
            eprintln!("[nmb][db] ошибка обновления индекса треков: {err}");
        }
    }

    fn update_track_cached_in_db(&self, track: &Track, cached: bool) {
        let Some(db) = self.db.as_ref() else {
            return;
        };
        if let Err(err) = db.set_track_cached(track, cached, db::unix_now()) {
            eprintln!("[nmb][db] ошибка обновления статуса кэша трека: {err}");
        }
    }

    fn local_search_fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.local_tracks.len().hash(&mut hasher);
        for track in &self.local_tracks {
            hash_track_identity(track, &mut hasher);
            track.album.hash(&mut hasher);
            track.duration_secs.hash(&mut hasher);
        }
        self.playlists.len().hash(&mut hasher);
        for playlist in &self.playlists {
            playlist.id.hash(&mut hasher);
            playlist.tracks.len().hash(&mut hasher);
            for track in &playlist.tracks {
                hash_track_identity(track, &mut hasher);
                track.album.hash(&mut hasher);
                track.duration_secs.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Перестраивает нормализованный локальный индекс только при изменении
    /// библиотеки или плейлистов.
    fn ensure_local_search_index(&mut self) {
        let fingerprint = self.local_search_fingerprint();
        if self.local_search_index_fingerprint == Some(fingerprint) {
            return;
        }
        if self.db.is_some() {
            let mut tracks = Vec::new();
            let mut seen = HashSet::new();
            let mut push_track = |track: &Track| {
                let source_key = match &track.source {
                    TrackSource::Local(path) => format!("local:{}", path.display()),
                    TrackSource::YouTube(id) => format!("yt:{id}"),
                    TrackSource::SoundCloud { id, .. } => format!("sc:{id}"),
                };
                if seen.insert(source_key) {
                    tracks.push(track.clone());
                }
            };
            for track in &self.local_tracks {
                push_track(track);
            }
            for playlist in &self.playlists {
                for track in &playlist.tracks {
                    push_track(track);
                }
            }
            self.sync_tracks_to_db(&tracks);
            self.local_search_index_fingerprint = Some(fingerprint);
            return;
        }
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut push_track = |track: &Track| {
            let source_key = match &track.source {
                TrackSource::Local(path) => format!("local:{}", path.display()),
                TrackSource::YouTube(id) => format!("yt:{id}"),
                TrackSource::SoundCloud { id, .. } => format!("sc:{id}"),
            };
            if !seen.insert(source_key) {
                return;
            }
            let path_lower = match &track.source {
                TrackSource::Local(path) => path.to_string_lossy().to_lowercase(),
                _ => String::new(),
            };
            entries.push(LocalSearchEntry {
                track: track.clone(),
                title_lower: normalize_artist_token(&track.title),
                artist_lower: normalize_artist_token(&track.artist),
                album_lower: normalize_artist_token(&track.album),
                path_lower,
            });
        };
        for track in &self.local_tracks {
            push_track(track);
        }
        for playlist in &self.playlists {
            for track in &playlist.tracks {
                push_track(track);
            }
        }
        self.local_search_index = entries;
        self.local_search_index_fingerprint = Some(fingerprint);
    }

    fn compute_home_results(&self, query: &str, cache_dir: &Path) -> Vec<Track> {
        let source_filter = self.config.home_source_filter;
        let mut scored: Vec<(i32, Track)> = Vec::new();
        let mut seen = HashSet::new();
        let use_song_dedup = source_filter == HomeSourceFilter::All;

        if matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::Local
        ) {
            let mut searched_in_db = false;
            if let Some(db) = self.db.as_ref() {
                match db.search_tracks_fts(query, MAX_SEARCH_RESULTS) {
                    Ok(tracks) => {
                        for (index, track) in tracks.into_iter().enumerate() {
                            let score =
                                (MAX_SEARCH_RESULTS as i64 - index as i64).max(1) as i32;
                            if use_song_dedup
                                && !seen.insert(soundcloud::track_dedup_key(&track))
                            {
                                continue;
                            }
                            scored.push((score, track));
                        }
                        searched_in_db = true;
                    }
                    Err(err) => eprintln!("[nmb][db] ошибка FTS-поиска: {err}"),
                }
            }
            if !searched_in_db {
                for entry in &self.local_search_index {
                    let score = score_local_search_entry(entry, query);
                    if score <= 0 {
                        continue;
                    }
                    if use_song_dedup && !seen.insert(soundcloud::track_dedup_key(&entry.track)) {
                        continue;
                    }
                    scored.push((score, entry.track.clone()));
                }
            }
        }
        if matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::SoundCloud
        ) {
            for track in &self.home_sc_results {
                let score = score_online_search_track(track, query);
                if use_song_dedup && !seen.insert(soundcloud::track_dedup_key(track)) {
                    continue;
                }
                scored.push((score, track.clone()));
            }
        }
        if matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::YouTube
        ) {
            for track in &self.home_yt_results {
                let score = score_online_search_track(track, query);
                if use_song_dedup && !seen.insert(soundcloud::track_dedup_key(track)) {
                    continue;
                }
                scored.push((score, track.clone()));
            }
        }

        scored.retain(|(_, track)| {
            duration_matches_filter(track.duration_secs, self.home_duration_filter)
                && (!self.home_cached_only || track_is_available_offline(cache_dir, track))
        });

        match self.home_sort {
            SearchSort::Relevance => {
                // Стабильная сортировка сохраняет порядок API для онлайн-источников
                // и порядок индекса для локальных результатов при равном score.
                scored.sort_by(|left, right| right.0.cmp(&left.0));
            }
            SearchSort::DurationAsc => {
                scored.sort_by(|left, right| {
                    left.1
                        .duration_secs
                        .cmp(&right.1.duration_secs)
                        .then_with(|| {
                            left.1
                                .title
                                .to_lowercase()
                                .cmp(&right.1.title.to_lowercase())
                        })
                });
            }
            SearchSort::DurationDesc => {
                scored.sort_by(|left, right| {
                    right
                        .1
                        .duration_secs
                        .cmp(&left.1.duration_secs)
                        .then_with(|| {
                            left.1
                                .title
                                .to_lowercase()
                                .cmp(&right.1.title.to_lowercase())
                        })
                });
            }
            SearchSort::TitleAz => {
                scored.sort_by(|left, right| {
                    left.1
                        .title
                        .to_lowercase()
                        .cmp(&right.1.title.to_lowercase())
                        .then_with(|| {
                            left.1
                                .artist
                                .to_lowercase()
                                .cmp(&right.1.artist.to_lowercase())
                        })
                });
            }
            SearchSort::ArtistAz => {
                scored.sort_by(|left, right| {
                    left.1
                        .artist
                        .to_lowercase()
                        .cmp(&right.1.artist.to_lowercase())
                        .then_with(|| {
                            left.1
                                .title
                                .to_lowercase()
                                .cmp(&right.1.title.to_lowercase())
                        })
                });
            }
        }

        scored
            .into_iter()
            .take(MAX_SEARCH_RESULTS)
            .map(|(_, track)| track)
            .collect()
    }

    fn compute_home_playlist_results(&self, query: &str) -> Vec<SearchPlaylist> {
        let source_filter = self.config.home_source_filter;
        let query = normalize_search_query(query);
        let mut playlists = Vec::new();
        if matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::Local
        ) {
            let mut local: Vec<(i32, SearchPlaylist)> = self
                .playlists
                .iter()
                .filter_map(|playlist| {
                    let score = score_playlist_title(&playlist.name, &query);
                    (score > 0).then(|| {
                        (
                            score,
                            SearchPlaylist::Local {
                                id: playlist.id.clone(),
                                name: playlist.name.clone(),
                                track_count: playlist.tracks.len(),
                                cover_track: playlist.tracks.first().cloned(),
                            },
                        )
                    })
                })
                .collect();
            local.sort_by(|left, right| {
                right
                    .0
                    .cmp(&left.0)
                    .then_with(|| playlist_title(&left.1).cmp(playlist_title(&right.1)))
            });
            playlists.extend(local.into_iter().map(|(_, playlist)| playlist));
        }
        if matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::YouTube
        ) {
            playlists.extend(
                self.home_yt_playlists
                    .iter()
                    .cloned()
                    .map(SearchPlaylist::Community),
            );
        }
        playlists.truncate(MAX_SEARCH_RESULTS);
        playlists
    }

    fn compute_search_items(
        &self,
        query: &str,
        cache_dir: &Path,
    ) -> Vec<SearchItem> {
        let tracks = self.compute_home_results(query, cache_dir);
        let playlists = self.compute_home_playlist_results(query);
        let mut items = Vec::with_capacity(MAX_SEARCH_RESULTS);
        match self.home_search_filter {
            HomeSearchFilter::All => {
                for playlist in playlists {
                    if items.len() >= MAX_SEARCH_RESULTS {
                        break;
                    }
                    items.push(SearchItem::Playlist(playlist));
                }
                for track in tracks {
                    if items.len() >= MAX_SEARCH_RESULTS {
                        break;
                    }
                    items.push(SearchItem::Track(track));
                }
            }
            HomeSearchFilter::Tracks => {
                items.extend(
                    tracks
                        .into_iter()
                        .take(MAX_SEARCH_RESULTS)
                        .map(SearchItem::Track),
                );
            }
            HomeSearchFilter::Playlists => {
                items.extend(
                    playlists
                        .into_iter()
                        .take(MAX_SEARCH_RESULTS)
                        .map(SearchItem::Playlist),
                );
            }
        }
        items
    }

    fn home_search_tracks(&self) -> Vec<Track> {
        self.home_results
            .iter()
            .filter_map(|item| match item {
                SearchItem::Track(track) => Some(track.clone()),
                SearchItem::Playlist(_) => None,
            })
            .collect()
    }

    fn drain_home_events(&mut self, ctx: &egui::Context) {
        let mut received = false;
        while let Ok((request_id, result)) = self.home_recs_rx.try_recv() {
            if request_id != self.home_recs_request_id {
                continue;
            }
            received = true;
            self.home_recs_loading = false;
            match result {
                Ok(tracks) => {
                    self.home_recommendations = tracks;
                    self.home_recs_error = None;
                }
                Err(message) => {
                    self.home_recs_error = Some(message);
                }
            }
        }
        while let Ok((request_id, result)) = self.home_search_rx.try_recv() {
            if request_id != self.home_search_request_id {
                continue;
            }
            received = true;
            self.home_sc_searching = false;
            let query = normalize_search_query(&self.home_input);
            match result {
                Ok(mut tracks) => {
                    tracks.truncate(MAX_SEARCH_RESULTS);
                    self.home_sc_error = None;
                    if !query.is_empty() {
                        self.put_cached_online_search(SEARCH_SOURCE_SC, &query, &tracks);
                    }
                    self.home_sc_results = tracks;
                }
                Err(message) => {
                    self.home_sc_error = Some(message);
                }
            }
            self.home_searching = self.home_sc_searching || self.home_yt_searching;
        }
        while let Ok((request_id, result)) = self.home_yt_search_rx.try_recv() {
            if request_id != self.home_search_request_id {
                continue;
            }
            received = true;
            self.home_yt_searching = false;
            let query = normalize_search_query(&self.home_input);
            match result {
                Ok(mut tracks) => {
                    tracks.truncate(MAX_SEARCH_RESULTS);
                    self.home_yt_error = None;
                    if !query.is_empty() {
                        self.put_cached_online_search(SEARCH_SOURCE_YT, &query, &tracks);
                    }
                    self.home_yt_results = tracks;
                }
                Err(message) => {
                    self.home_yt_error = Some(message);
                }
            }
            self.home_searching = self.home_sc_searching
                || self.home_yt_searching
                || self.home_yt_playlists_searching;
        }
        while let Ok((request_id, result)) = self.home_yt_playlists_rx.try_recv() {
            if request_id != self.home_search_request_id {
                continue;
            }
            received = true;
            self.home_yt_playlists_searching = false;
            match result {
                Ok(playlists) => {
                    self.home_yt_playlists = playlists;
                    self.home_yt_playlists.truncate(SEARCH_PLAYLIST_FETCH_LIMIT);
                }
                Err(message) => {
                    eprintln!("[nmb][yt] поиск плейлистов: {message}");
                    self.home_yt_playlists.clear();
                }
            }
            self.home_searching = self.home_sc_searching
                || self.home_yt_searching
                || self.home_yt_playlists_searching;
        }
        while let Ok((request_id, result)) = self.home_yt_recs_rx.try_recv() {
            if request_id != self.home_yt_recs_request_id {
                continue;
            }
            received = true;
            self.home_yt_recs_loading = false;
            match result {
                Ok(mut tracks) => {
                    tracks.truncate(MAX_SEARCH_RESULTS);
                    self.home_yt_recommendations = tracks;
                    self.home_yt_recs_error = None;
                }
                Err(message) => {
                    self.home_yt_recs_error = Some(message);
                }
            }
        }
        if received {
            ctx.request_repaint();
        }
    }

    fn home_tab_ui(&mut self, ui: &mut egui::Ui) {
        let mut home_theme = self.theme.clone();
        // Home: строгая геометрия, острые углы у новых элементов.
        home_theme.rounding = 0.0;
        home_theme.button_rounding = 0.0;
        home_theme.window_rounding = 0.0;
        let language = self.config.language;
        let t = i18n::tr(language);
        let source_filter = self.config.home_source_filter;
        let show_sc_source = matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::SoundCloud
        );
        let show_yt_source = matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::YouTube
        );
        let show_local_source = matches!(
            source_filter,
            HomeSourceFilter::All | HomeSourceFilter::Local
        );

        if self.home_input.trim().is_empty()
            && !self.home_recs_loading
            && !self.home_yt_recs_loading
            && !self.home_recs_loaded
            && (self.home_recommendations.is_empty() || self.home_yt_recommendations.is_empty())
        {
            self.start_home_recommendations(false);
            self.start_home_youtube_recommendations(false);
        }

        // Единый ряд подвкладок Home: All / Local / YouTube / SoundCloud.
        let filter_theme = self.theme.clone();
        let mut selected_source_filter = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (filter, id_salt, label) in [
                (HomeSourceFilter::All, "all", t.all),
                (HomeSourceFilter::Local, "local", t.tab_local),
                (HomeSourceFilter::YouTube, "youtube", t.tab_youtube),
                (HomeSourceFilter::SoundCloud, "soundcloud", t.tab_soundcloud),
            ] {
                if home_source_tab(
                    ui,
                    &filter_theme,
                    id_salt,
                    label,
                    self.config.home_source_filter == filter,
                ) {
                    selected_source_filter = Some(filter);
                }
            }
        });
        if let Some(filter) = selected_source_filter {
            if filter != self.config.home_source_filter {
                self.config.home_source_filter = filter;
                self.persist_config();
                if filter == HomeSourceFilter::Local {
                    self.home_search_deadline = None;
                } else if self.home_search_deadline.is_none()
                    && !self.home_input.trim().is_empty()
                {
                    self.ensure_home_search_sources(false);
                }
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(8.0);

        let response = tab_search_input(
            ui,
            &home_theme,
            &mut self.home_input,
            Tab::Home.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::Home,
        );
        if self.focus_home_search {
            response.request_focus();
            self.active_input_tab = Some(Tab::Home);
            self.focus_home_search = false;
        }
        let submitted = ui.input(|input| input.key_pressed(egui::Key::Enter))
            && (response.has_focus() || response.lost_focus());
        if response.changed() {
            self.reset_home_search();
            if !self.home_input.trim().is_empty()
                && source_filter != HomeSourceFilter::Local
            {
                let delay = Duration::from_millis(450);
                self.home_search_deadline = Some(Instant::now() + delay);
                ui.ctx().request_repaint_after(delay);
            }
        }
        ui.add_space(8.0);

        let mut clear_clicked = false;
        let mut refresh_clicked = false;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let clear_button = Button::new(
                RichText::new("×")
                    .size(14.0)
                    .color(home_theme.text_muted),
            )
            .stroke(Stroke::NONE)
            .rounding(Rounding::ZERO);
            if ui
                .add(clear_button)
                .on_hover_text(t.clear_search)
                .clicked()
            {
                clear_clicked = true;
            }
            let refresh_button = Button::new(
                RichText::new(t.refresh)
                    .size(12.5)
                    .color(home_theme.text_primary),
            )
            .fill(home_theme.surface)
            .stroke(home_theme.border_stroke())
            .rounding(Rounding::ZERO);
            if ui.add(refresh_button).clicked() {
                refresh_clicked = true;
            }
            let searching = (show_sc_source && self.home_sc_searching)
                || (show_yt_source && self.home_yt_searching)
                || (show_yt_source && self.home_yt_playlists_searching)
                || (self.home_search_deadline.is_some()
                    && !self.home_input.trim().is_empty());
            if searching {
                ui.add(
                    Label::new(
                        RichText::new(t.status_searching)
                            .size(12.5)
                            .color(home_theme.text_muted),
                    )
                    .selectable(false),
                );
            } else if let Some(status) = self.home_status.clone().filter(|text| !text.is_empty())
            {
                ui.add(
                    Label::new(
                        RichText::new(status)
                            .size(12.5)
                            .color(home_theme.text_muted),
                    )
                    .selectable(false),
                );
            }
        });

        if clear_clicked {
            self.home_input.clear();
            self.reset_home_search();
            if !self.home_recs_loading
                && !self.home_yt_recs_loading
                && !self.home_recs_loaded
                && (self.home_recommendations.is_empty()
                    || self.home_yt_recommendations.is_empty())
            {
                self.start_home_recommendations(false);
                self.start_home_youtube_recommendations(false);
            }
        }
        if submitted {
            let query = self.home_input.clone();
            self.record_search_history(&query);
            self.start_home_search(false);
        }
        if refresh_clicked {
            if self.home_input.trim().is_empty() {
                self.start_home_recommendations(true);
                self.start_home_youtube_recommendations(true);
                self.home_shelves_filter = None;
                self.start_community_playlists(true);
            } else {
                let query = self.home_input.clone();
                self.record_search_history(&query);
                self.start_home_search(true);
            }
        }
        if !self.home_input.trim().is_empty() && self.home_search_deadline.is_none() {
            self.ensure_home_search_sources(false);
        }

        let showing_recommendations = self.home_input.trim().is_empty();
        if showing_recommendations {
            self.ensure_home_shelves();
            if source_filter != HomeSourceFilter::Local {
                self.ensure_community_playlists();
            }
        }
        let query = normalize_search_query(&self.home_input);
        let recent_history = if showing_recommendations {
            self.search_history_entries()
        } else {
            Vec::new()
        };
        let mut history_selected: Option<String> = None;
        let mut history_removed: Option<usize> = None;
        let mut clear_history_clicked = false;
        let mut reset_filters_clicked = false;

        if !showing_recommendations {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (filter, label) in [
                    (HomeSearchFilter::All, t.all),
                    (HomeSearchFilter::Tracks, t.tracks),
                    (HomeSearchFilter::Playlists, t.playlists),
                ] {
                    if filter_chip(
                        ui,
                        &home_theme,
                        label,
                        self.home_search_filter == filter,
                    ) {
                        self.home_search_filter = filter;
                    }
                }
            });
            // Компактная панель фильтров: длительность + только кэш.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (filter, label) in [
                    (SearchDurationFilter::Any, t.duration_any),
                    (SearchDurationFilter::Short, t.duration_short),
                    (SearchDurationFilter::Medium, t.duration_medium),
                    (SearchDurationFilter::Long, t.duration_long),
                ] {
                    if filter_chip(ui, &home_theme, label, self.home_duration_filter == filter) {
                        self.home_duration_filter = filter;
                    }
                }
                if filter_chip(ui, &home_theme, t.all, !self.home_cached_only) {
                    self.home_cached_only = false;
                }
                if filter_chip(ui, &home_theme, t.cached_only, self.home_cached_only) {
                    self.home_cached_only = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(
                    Label::new(
                        RichText::new(t.sort_by)
                            .size(11.5)
                            .color(home_theme.text_muted),
                    )
                    .selectable(false),
                );
                for (sort, label) in [
                    (SearchSort::Relevance, t.sort_relevance),
                    (SearchSort::DurationAsc, t.sort_duration_asc),
                    (SearchSort::DurationDesc, t.sort_duration_desc),
                    (SearchSort::TitleAz, t.sort_title_az),
                    (SearchSort::ArtistAz, t.sort_artist_az),
                ] {
                    if filter_chip(ui, &home_theme, label, self.home_sort == sort) {
                        self.home_sort = sort;
                    }
                }
            });

            if show_local_source {
                self.ensure_local_search_index();
            }
            let cache_dir = self.config.cache_dir();
            let display_items = self.compute_search_items(&query, &cache_dir);
            self.home_results = display_items;
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let count_label = t
                    .results_count
                    .replace("{count}", &self.home_results.len().to_string());
                ui.add(
                    Label::new(
                        RichText::new(count_label)
                            .size(12.0)
                            .color(home_theme.text_muted),
                    )
                    .selectable(false),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let clear_filters_button = Button::new(
                        RichText::new(t.clear_filters)
                            .size(12.0)
                            .color(home_theme.text_primary),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::ZERO);
                    if ui.add(clear_filters_button).clicked() {
                        reset_filters_clicked = true;
                    }
                });
            });
        } else if !recent_history.is_empty() {
            // Недавние запросы: компактные чипы с удалением и очисткой истории.
            ui.add_space(8.0);
            let history = &recent_history;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add(
                    Label::new(
                        RichText::new(t.recent_searches)
                            .size(11.5)
                            .strong()
                            .color(home_theme.text_muted),
                    )
                    .selectable(false),
                );
                for (index, query_text) in history.iter().enumerate() {
                    let chip = Button::new(
                        RichText::new(query_text)
                            .size(12.0)
                            .color(home_theme.text_primary),
                    )
                    .fill(home_theme.surface)
                    .stroke(home_theme.border_stroke())
                    .rounding(Rounding::ZERO);
                    if ui.add(chip).clicked() {
                        history_selected = Some(query_text.clone());
                    }
                    let remove_button = Button::new(
                        RichText::new("×")
                            .size(12.0)
                            .color(home_theme.text_muted),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::ZERO);
                    if ui
                        .add(remove_button)
                        .on_hover_text(t.clear_search)
                        .clicked()
                    {
                        history_removed = Some(index);
                    }
                }
                let clear_history_button = Button::new(
                    RichText::new(t.clear_history)
                        .size(11.5)
                        .color(home_theme.text_muted),
                )
                .stroke(Stroke::NONE)
                .rounding(Rounding::ZERO);
                if ui.add(clear_history_button).clicked() {
                    clear_history_clicked = true;
                }
            });
        }

        if reset_filters_clicked {
            self.home_search_filter = HomeSearchFilter::All;
            self.home_duration_filter = SearchDurationFilter::Any;
            self.home_cached_only = false;
            self.home_sort = SearchSort::Relevance;
        }
        if let Some(index) = history_removed {
            self.remove_search_history_at(index);
        } else if clear_history_clicked {
            self.clear_search_history();
        } else if let Some(query_text) = history_selected {
            self.home_input = query_text.clone();
            self.record_search_history(&query_text);
            self.start_home_search(false);
            ui.ctx().request_repaint();
        }
        ui.add_space(12.0);

        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let shelf_theme = self.theme.clone();
        let mut listen_again_actions = RowActions::default();
        let mut long_time_actions = RowActions::default();
        let mut sc_actions = RowActions::default();
        let mut yt_actions = RowActions::default();
        let mut search_actions = RowActions::default();
        let sc_loading = self.home_recs_loading;
        let sc_error = self.home_recs_error.clone();
        let yt_loading = self.home_yt_recs_loading;
        let yt_error = self.home_yt_recs_error.clone();
        let sc_tracks = &self.home_recommendations;
        let yt_tracks = &self.home_yt_recommendations;
        let listen_again_tracks = &self.home_listen_again;
        let long_time_tracks = &self.home_long_time_no_see;
        let community_visible = if showing_recommendations
            && source_filter != HomeSourceFilter::Local
        {
            self.visible_community_playlists()
        } else {
            Vec::new()
        };
        let community_loading = self.community_playlists_loading;
        let community_loaded = self.community_playlists_loaded;
        let community_error = self.community_playlists_error.clone();
        let mut community_retry = false;
        let mut community_open: Option<CommunityPlaylist> = None;
        let show_source_badge = source_filter == HomeSourceFilter::All;
        let sc_search_error = self.home_sc_error.clone();
        let yt_search_error = self.home_yt_error.clone();
        let sc_searching = self.home_sc_searching;
        let yt_searching = self.home_yt_searching;
        let playlists_searching =
            show_yt_source && self.home_yt_playlists_searching;
        let search_pending = (show_sc_source && sc_searching)
            || (show_yt_source && yt_searching)
            || playlists_searching
            || (self.home_search_deadline.is_some() && !query.is_empty());
        let search_status = self.home_status.clone();
        let search_items = &self.home_results;
        let mut search_open_playlist: Option<SearchPlaylist> = None;
        let mut cover_loader = PlaylistCoverLoader {
            cache_dir: &cache_dir,
            art_cache: &self.art_cache,
            art_pending: &mut self.art_pending,
            art_req_tx: &self.art_req_tx,
            art_requests_this_frame: &mut self.art_requests_this_frame,
        };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                if showing_recommendations {
                    if !listen_again_tracks.is_empty() {
                        listen_again_actions = render_home_shelf(
                            ui,
                            &shelf_theme,
                            language,
                            &mut cover_loader,
                            "listen_again",
                            t.listen_again,
                            listen_again_tracks,
                            current_source.as_ref(),
                        );
                        ui.add_space(14.0);
                    }
                    if !long_time_tracks.is_empty() {
                        long_time_actions = render_home_shelf(
                            ui,
                            &shelf_theme,
                            language,
                            &mut cover_loader,
                            "long_time_no_see",
                            t.long_time_no_see,
                            long_time_tracks,
                            current_source.as_ref(),
                        );
                        ui.add_space(14.0);
                    }
                    if showing_recommendations && source_filter != HomeSourceFilter::Local {
                        let (retry, open) = render_community_shelf(
                            ui,
                            &shelf_theme,
                            language,
                            &mut cover_loader,
                            t.community_playlists,
                            &community_visible,
                            community_loading,
                            community_loaded,
                            community_error.as_deref(),
                        );
                        community_retry = retry;
                        if open.is_some() {
                            community_open = open;
                        }
                        ui.add_space(14.0);
                    }
                    ui.add(
                        Label::new(
                            RichText::new(t.recommendations)
                                .size(16.0)
                                .strong()
                                .color(home_theme.text_primary),
                        )
                        .selectable(false),
                    );
                    ui.add_space(6.0);

                    if source_filter == HomeSourceFilter::Local {
                        ui.add(
                            Label::new(
                                RichText::new(t.search_local)
                                    .size(13.0)
                                    .color(home_theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                    if show_sc_source {
                        ui.add(
                            Label::new(
                                RichText::new(t.tab_soundcloud)
                                    .size(14.0)
                                    .strong()
                                    .color(home_theme.text_muted),
                            )
                            .selectable(false),
                        );
                        ui.add_space(4.0);
                        if sc_loading && sc_tracks.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(t.loading_online_tracks)
                                        .size(13.0)
                                        .color(home_theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else if let Some(message) =
                            sc_error.as_deref().filter(|_| sc_tracks.is_empty())
                        {
                            ui.add(
                                Label::new(
                                    RichText::new(short_error_message(message))
                                        .size(13.0)
                                        .color(home_theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else if sc_tracks.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(t.no_online_tracks)
                                        .size(13.0)
                                        .color(home_theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else {
                            sc_actions = render_track_list_rows(
                                ui,
                                &home_theme,
                                language,
                                &mut cover_loader,
                                sc_tracks,
                                current_source.as_ref(),
                                is_playing,
                            );
                        }
                    }

                    if show_sc_source && show_yt_source {
                        ui.add_space(14.0);
                        ui.separator();
                        ui.add_space(8.0);
                    }

                    if show_yt_source {
                        ui.add(
                            Label::new(
                                RichText::new(t.tab_youtube)
                                    .size(14.0)
                                    .strong()
                                    .color(home_theme.text_muted),
                            )
                            .selectable(false),
                        );
                        ui.add_space(4.0);
                        if yt_loading && yt_tracks.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(t.loading_online_tracks)
                                        .size(13.0)
                                        .color(home_theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else if let Some(message) =
                            yt_error.as_deref().filter(|_| yt_tracks.is_empty())
                        {
                            ui.add(
                                Label::new(
                                    RichText::new(short_error_message(message))
                                        .size(13.0)
                                        .color(home_theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else if yt_tracks.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(t.no_online_tracks)
                                        .size(13.0)
                                        .color(home_theme.text_muted),
                                )
                                .selectable(false),
                            );
                        } else {
                            yt_actions = render_track_list_rows(
                                ui,
                                &home_theme,
                                language,
                                &mut cover_loader,
                                yt_tracks,
                                current_source.as_ref(),
                                is_playing,
                            );
                        }
                    }
                    }
                } else {
                    if show_sc_source {
                        if let Some(message) = sc_search_error.as_deref().filter(|_| !sc_searching)
                        {
                            search_error_banner(
                                ui,
                                &home_theme,
                                t.tab_soundcloud,
                                &short_error_message(message),
                            );
                        }
                    }
                    if show_yt_source {
                        if let Some(message) = yt_search_error.as_deref().filter(|_| !yt_searching)
                        {
                            search_error_banner(
                                ui,
                                &home_theme,
                                t.tab_youtube,
                                &short_error_message(message),
                            );
                        }
                    }
                    if search_items.is_empty() {
                        let message = if search_pending {
                            t.status_searching
                        } else if let Some(status) =
                            search_status.as_deref().filter(|text| !text.is_empty())
                        {
                            status
                        } else {
                            t.nothing_found
                        };
                        ui.add(
                            Label::new(
                                RichText::new(message)
                                    .size(13.0)
                                    .color(home_theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                        let (actions, open_playlist) = render_search_items(
                            ui,
                            &home_theme,
                            language,
                            &mut cover_loader,
                            search_items,
                            current_source.as_ref(),
                            is_playing,
                            show_source_badge,
                        );
                        search_actions = actions;
                        if open_playlist.is_some() {
                            search_open_playlist = open_playlist;
                        }
                    }
                }
            });

        self.dispatch_home_row_actions(
            ui.ctx(),
            listen_again_actions,
            HomeListKind::ListenAgain,
        );
        self.dispatch_home_row_actions(ui.ctx(), long_time_actions, HomeListKind::LongTimeNoSee);
        self.dispatch_home_row_actions(ui.ctx(), sc_actions, HomeListKind::SoundCloudRecs);
        self.dispatch_home_row_actions(ui.ctx(), yt_actions, HomeListKind::YouTubeRecs);
        self.dispatch_home_row_actions(ui.ctx(), search_actions, HomeListKind::Search);
        if let Some(playlist) = search_open_playlist {
            self.open_search_playlist(playlist, ui.ctx());
        }
        if community_retry {
            self.start_community_playlists(true);
        }
        if let Some(playlist) = community_open {
            self.open_community_playlist(playlist, ui.ctx());
        }
    }

    fn queue_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        tab_search_input(
            ui,
            &theme,
            &mut self.queue_query,
            Tab::Queue.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::Queue,
        );
        if let Some(status) = self.queue_status.as_deref() {
            ui.add_space(8.0);
            ui.add(
                Label::new(
                    RichText::new(status)
                        .size(12.5)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        }
        ui.add_space(10.0);

        if self.queue.is_empty() {
            empty_state(ui, t.queue_empty);
            return;
        }

        let query = normalize_search_query(&self.queue_query);
        let mut scored: Vec<(i32, Track)> = self
            .queue
            .iter()
            .filter_map(|track| {
                let score = if query.is_empty() {
                    0
                } else {
                    rank_track(track, &query)
                };
                (query.is_empty() || score > 0).then(|| (score, track.clone()))
            })
            .collect();
        if !query.is_empty() {
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.title.to_lowercase().cmp(&b.1.title.to_lowercase()))
            });
        }
        let display_queue: Vec<Track> = scored.into_iter().map(|(_, track)| track).collect();
        if display_queue.is_empty() {
            empty_state(ui, t.nothing_found);
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                actions = render_track_rows(
                    ui,
                    &theme,
                    language,
                    &cache_dir,
                    &display_queue,
                    current_source.as_ref(),
                    self.player.is_playing,
                );
            });
        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = display_queue.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.queue_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = display_queue.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = display_queue.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.play {
            if query.is_empty() {
                self.select_track_from(TrackList::Queue, index);
            } else {
                self.play_track_from_vec(display_queue, index);
            }
        }
    }

    fn settings_tab_ui(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                self.settings_tab_content(ui);
            });
    }

    fn settings_tab_content(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(ui.available_width());
        let language = self.config.language;
        let t = i18n::tr(language);
        let theme_snapshot = self.theme.clone();
        let mut theme = self.theme.clone();
        let mut changed = false;
        let mut new_language: Option<Language> = None;
        let mut selected_custom: Option<Theme> = None;
        let mut delete_custom_index: Option<usize> = None;
        let mut reset_clicked = false;
        let mut save_theme_clicked = false;
        let mut copy_json_clicked = false;
        let mut import_json_clicked = false;
        let mut theme_name_input = self.theme_name_input.clone();
        let mut theme_import_input = self.theme_import_input.clone();
        let custom_themes_snapshot = self.config.custom_themes.clone();

        // --- Sidebar: видимость разделов левого бара ---
        settings_section_header(ui, &theme, t.sidebar);
        let mut sidebar_changed = false;
        {
            let sidebar_rows = [
                (Tab::Home.title_for(language), &mut self.config.sidebar_show_home),
                (Tab::Library.title_for(language), &mut self.config.sidebar_show_library),
                (Tab::YouTube.title_for(language), &mut self.config.sidebar_show_youtube),
                (Tab::SoundCloud.title_for(language), &mut self.config.sidebar_show_soundcloud),
                (Tab::Queue.title_for(language), &mut self.config.sidebar_show_queue),
                (Tab::Playlists.title_for(language), &mut self.config.sidebar_show_playlists),
                (Tab::History.title_for(language), &mut self.config.sidebar_show_history),
                (t.collapse_sidebar, &mut self.config.sidebar_collapsed),
            ];
            for (label, visible_flag) in sidebar_rows {
                let mut visible = *visible_flag;
                if settings_checkbox_row(ui, &theme, label, &mut visible) {
                    *visible_flag = visible;
                    sidebar_changed = true;
                }
            }
        }
        if sidebar_changed {
            self.ensure_active_tab_visible();
            self.persist_config();
        }

        // --- Smart playlists visibility ---
        let mut smart_visibility_changed = false;
        let mut show_liked_playlist = self.config.show_liked_playlist;
        if settings_checkbox_row(
            ui,
            &theme,
            t.show_liked_playlist,
            &mut show_liked_playlist,
        ) {
            self.config.show_liked_playlist = show_liked_playlist;
            smart_visibility_changed = true;
        }
        let mut show_cached_playlist = self.config.show_cached_playlist;
        if settings_checkbox_row(
            ui,
            &theme,
            t.show_cached_playlist,
            &mut show_cached_playlist,
        ) {
            self.config.show_cached_playlist = show_cached_playlist;
            smart_visibility_changed = true;
        }
        if smart_visibility_changed {
            if let Some(system) = self
                .selected_playlist_id
                .as_deref()
                .and_then(SystemPlaylist::from_id)
            {
                if !system.visible(&self.config) {
                    self.selected_playlist_id = None;
                }
            }
            self.persist_config();
        }

        // --- Audio / Behavior: настройки плеера ---
        settings_section_header(ui, &theme, t.audio_behavior);
        let mut volume = self.player.volume;
        if settings_slider_row(ui, &theme, t.volume, &mut volume, 0.0, 1.0, 2) {
            self.set_volume(volume);
            self.persist_config();
        }
        let mut shuffle_enabled = self.player.shuffle;
        if settings_checkbox_row(ui, &theme, t.shuffle, &mut shuffle_enabled) {
            self.player.shuffle = shuffle_enabled;
            self.persist_config();
        }
        let mut repeat_enabled = self.player.repeat_one;
        if settings_checkbox_row(ui, &theme, t.repeat_one, &mut repeat_enabled) {
            self.player.repeat_one = repeat_enabled;
            self.persist_config();
        }
        let mut selected_language = language;
        let language_text = match selected_language {
            Language::En => t.language_english,
            Language::Ru => t.language_russian,
        };
        if settings_combo_row(
            ui,
            &theme,
            t.language,
            "language",
            language_text,
            &mut selected_language,
            |ui, value| {
                ui.selectable_value(value, Language::En, t.language_english);
                ui.selectable_value(value, Language::Ru, t.language_russian);
            },
        ) {
            new_language = Some(selected_language);
        }

        let mut media_keys_enabled = self.config.media_keys_enabled;
        if settings_checkbox_row(ui, &theme, t.media_keys, &mut media_keys_enabled) {
            self.config.media_keys_enabled = media_keys_enabled;
            self.media_metadata_dirty = true;
            self.media_keys.sync_enabled(media_keys_enabled, ui.ctx());
            self.persist_config();
        }

        // --- Animations: режим и скорость микро-анимаций ---
        settings_section_header(ui, &theme, t.animations);
        let mut animations_mode = self.config.animations;
        let animations_text = match animations_mode {
            AnimationsMode::On => t.animations_on,
            AnimationsMode::Reduced => t.animations_reduced,
            AnimationsMode::Off => t.animations_off,
        };
        if settings_combo_row(
            ui,
            &theme,
            t.animations,
            "animations_mode",
            animations_text,
            &mut animations_mode,
            |ui, value| {
                ui.selectable_value(value, AnimationsMode::On, t.animations_on);
                ui.selectable_value(value, AnimationsMode::Reduced, t.animations_reduced);
                ui.selectable_value(value, AnimationsMode::Off, t.animations_off);
            },
        ) {
            self.config.animations = animations_mode;
            apply_ui_animations(ui.ctx(), self.config.animations, self.config.animation_speed);
            self.persist_config();
        }
        let mut animation_speed = self.config.animation_speed;
        if settings_slider_row(
            ui,
            &theme,
            t.animation_speed,
            &mut animation_speed,
            0.5,
            2.5,
            2,
        ) {
            self.config.animation_speed = animation_speed.clamp(0.5, 2.5);
            apply_ui_animations(ui.ctx(), self.config.animations, self.config.animation_speed);
            self.persist_config();
        }
        let mut ui_scale = self.config.ui_scale;
        let ui_scale_text = format!("{}%", (ui_scale * 100.0).round() as i32);
        if settings_combo_row(
            ui,
            &theme,
            t.ui_scale,
            "ui_scale",
            &ui_scale_text,
            &mut ui_scale,
            |ui, value| {
                for option in UI_SCALE_OPTIONS.iter().copied() {
                    ui.selectable_value(
                        value,
                        option,
                        format!("{}%", (option * 100.0).round() as i32),
                    );
                }
            },
        ) {
            self.config.ui_scale = ui_scale.clamp(0.8, 1.5);
            ui.ctx().set_zoom_factor(self.config.ui_scale);
            self.persist_config();
        }

        // --- YouTube Cookies: режим и путь/браузер (сами cookies не храним) ---
        settings_section_header(ui, &theme, t.cookies);
        let mut cookies_mode = self.config.cookies_mode;
        let cookies_text = match cookies_mode {
            YoutubeCookiesMode::Off => t.cookies_mode_off,
            YoutubeCookiesMode::File => t.cookies_mode_file,
            YoutubeCookiesMode::Browser => t.cookies_mode_browser,
        };
        if settings_combo_row(
            ui,
            &theme,
            t.cookies,
            "cookies_mode",
            cookies_text,
            &mut cookies_mode,
            |ui, value| {
                ui.selectable_value(value, YoutubeCookiesMode::Off, t.cookies_mode_off);
                ui.selectable_value(value, YoutubeCookiesMode::File, t.cookies_mode_file);
                ui.selectable_value(
                    value,
                    YoutubeCookiesMode::Browser,
                    t.cookies_mode_browser,
                );
            },
        ) {
            self.config.cookies_mode = cookies_mode;
            self.persist_config();
        }

        let mut cookies_file = self.config.cookies_file.clone().unwrap_or_default();
        let mut cookies_file_changed = false;
        if self.config.cookies_mode == YoutubeCookiesMode::File {
            cookies_file_changed = settings_text_row(
                ui,
                &theme,
                t.cookies_file,
                "/home/user/cookies.txt",
                &mut cookies_file,
            );
            let trimmed = cookies_file.trim();
            let file_exists = !trimmed.is_empty() && std::path::Path::new(trimmed).is_file();
            if !file_exists {
                ui.add(
                    Label::new(
                        RichText::new(t.cookies_file_missing)
                            .size(11.5)
                            .color(theme.danger),
                    )
                    .selectable(false),
                );
            }
        }
        if cookies_file_changed {
            let trimmed = cookies_file.trim();
            self.config.cookies_file = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
            self.persist_config();
        }

        let mut cookies_browser = self.config.cookies_browser.clone().unwrap_or_default();
        let mut cookies_browser_changed = false;
        if self.config.cookies_mode == YoutubeCookiesMode::Browser {
            cookies_browser_changed = settings_text_row(
                ui,
                &theme,
                t.cookies_browser,
                "firefox / firefox:default",
                &mut cookies_browser,
            );
        }
        if cookies_browser_changed {
            let trimmed = cookies_browser.trim();
            self.config.cookies_browser = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
            self.persist_config();
        }
        ui.add_space(4.0);
        ui.add(
            Label::new(
                RichText::new(t.cookies_hint)
                    .size(11.5)
                    .color(theme.text_muted),
            )
            .selectable(false),
        );

        // --- Appearance: темы и редактор ---
        settings_section_header(ui, &theme, t.appearance);
        let theme_name = if theme.name() == "Custom" {
            t.custom_theme
        } else {
            theme.name()
        };
        ui.add(
            Label::new(
                RichText::new(format!("{}: {}", t.theme, theme_name))
                    .size(13.0)
                    .color(theme.text_muted),
            )
            .selectable(false),
        );
        ui.add_space(8.0);

        // Встроенные пресеты — их нельзя удалить.
        ui.horizontal_wrapped(|ui| {
            for (name, preset) in Theme::presets() {
                let selected = preset == theme;
                let mut button = Button::new(
                    RichText::new(name)
                        .size(13.0)
                        .color(if selected { Color32::WHITE } else { theme.text_primary }),
                )
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm()));
                if selected {
                    button = button.fill(theme.accent);
                } else {
                    button = button.fill(theme.surface);
                }
                if ui.add(button).clicked() && theme != preset {
                    theme = preset;
                    changed = true;
                }
            }
        });

        // Пользовательские темы из config.json.
        ui.add_space(14.0);
        ui.label(
            RichText::new(t.custom_themes)
                .size(15.0)
                .strong()
                .color(theme.text_primary),
        );
        ui.add_space(4.0);
        if custom_themes_snapshot.is_empty() {
            ui.add(
                Label::new(
                    RichText::new(t.no_custom_themes)
                        .size(12.5)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        } else {
            for (index, custom) in custom_themes_snapshot.iter().enumerate() {
                ui.horizontal(|ui| {
                    let selected = *custom == theme;
                    let mut button = Button::new(
                        RichText::new(custom.name())
                            .size(13.0)
                            .color(if selected { Color32::WHITE } else { theme.text_primary }),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if selected {
                        button = button.fill(theme.accent);
                    } else {
                        button = button.fill(theme.surface);
                    }
                    if ui.add(button).clicked() && *custom != theme {
                        selected_custom = Some(custom.clone());
                    }
                    let delete_button = Button::new(
                        RichText::new(t.delete)
                            .size(12.0)
                            .color(theme.danger),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(delete_button).clicked() {
                        delete_custom_index = Some(index);
                    }
                });
            }
        }

        // Редактор темы в сворачиваемой панели с живым предпросмотром.
        ui.add_space(16.0);
        egui::CollapsingHeader::new(
            RichText::new(t.theme_editor)
                .size(15.0)
                .strong()
                .color(theme.text_primary),
        )
        .id_salt("settings_theme_editor")
        .default_open(true)
        .show(ui, |ui| {
            ui.add_space(6.0);
            Frame::none()
                .fill(theme.surface)
                .stroke(theme.border_stroke())
                .rounding(Rounding::same(theme.radius_md()))
                .inner_margin(Margin::same(14.0))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing =
                        egui::vec2(theme.item_spacing, theme.item_spacing);
                    egui::Grid::new("settings_theme_colors")
                        .num_columns(2)
                        .spacing([18.0, theme.item_spacing])
                        .show(ui, |ui| {
                            if color_edit_row(ui, t.color_accent, theme.text_muted, &mut theme.accent) {
                                let [r, g, b, _] = theme.accent.to_srgba_unmultiplied();
                                theme.accent_hover = Color32::from_rgb(
                                    r.saturating_add(18),
                                    g.saturating_add(18),
                                    b.saturating_add(18),
                                );
                                changed = true;
                            }
                            ui.end_row();

                            changed |= color_edit_row(ui, t.color_bg, theme.text_muted, &mut theme.bg_primary);
                            ui.end_row();
                            changed |= color_edit_row(ui, t.color_panels, theme.text_muted, &mut theme.bg_secondary);
                            ui.end_row();
                            changed |= color_edit_row(ui, t.color_surface, theme.text_muted, &mut theme.surface);
                            ui.end_row();
                            changed |= color_edit_row(ui, t.color_text_primary, theme.text_muted, &mut theme.text_primary);
                            ui.end_row();
                            changed |= color_edit_row(ui, t.color_text_muted, theme.text_muted, &mut theme.text_muted);
                            ui.end_row();
                            changed |= color_edit_row(ui, t.color_hover, theme.text_muted, &mut theme.accent_hover);
                            ui.end_row();
                            changed |= color_edit_row(ui, t.color_danger, theme.text_muted, &mut theme.danger);
                            ui.end_row();
                            changed |= rgb_edit_row(ui, t.bottom_bar, theme.text_muted, &mut theme.bottom_bar_bg);
                            ui.end_row();
                            changed |= rgb_edit_row(ui, t.border_color, theme.text_muted, &mut theme.border_color);
                            ui.end_row();
                        });

                    let slider_theme = theme.clone();
                    ui.add_space(10.0);
                    if settings_slider_row(
                        ui,
                        &slider_theme,
                        t.rounding,
                        &mut theme.rounding,
                        0.0,
                        16.0,
                        1,
                    ) {
                        theme.window_rounding = (theme.rounding + 2.0).clamp(0.0, 24.0);
                        theme.button_rounding = theme.rounding.clamp(0.0, 20.0);
                        changed = true;
                    }
                    if settings_slider_row(
                        ui,
                        &slider_theme,
                        t.window_rounding,
                        &mut theme.window_rounding,
                        0.0,
                        24.0,
                        1,
                    ) {
                        changed = true;
                    }
                    if settings_slider_row(
                        ui,
                        &slider_theme,
                        t.button_rounding,
                        &mut theme.button_rounding,
                        0.0,
                        20.0,
                        1,
                    ) {
                        changed = true;
                    }
                    if settings_slider_row(
                        ui,
                        &slider_theme,
                        t.spacing,
                        &mut theme.spacing,
                        2.0,
                        16.0,
                        1,
                    ) {
                        changed = true;
                    }
                    if settings_slider_row(
                        ui,
                        &slider_theme,
                        t.item_spacing,
                        &mut theme.item_spacing,
                        2.0,
                        16.0,
                        1,
                    ) {
                        changed = true;
                    }
                    if settings_slider_row(
                        ui,
                        &slider_theme,
                        t.border_width,
                        &mut theme.border_width,
                        0.0,
                        2.0,
                        1,
                    ) {
                        changed = true;
                    }
                });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut theme_name_input)
                        .hint_text(t.theme_name_placeholder)
                        .desired_width(200.0)
                        .text_color(theme.text_primary),
                );
                let save_button = Button::new(
                    RichText::new(t.save_as_theme)
                        .size(12.5)
                        .color(Color32::WHITE),
                )
                .fill(theme.accent)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm()));
                if ui.add(save_button).clicked() {
                    save_theme_clicked = true;
                }
                let copy_button = Button::new(
                    RichText::new(t.copy_json)
                        .size(12.5)
                        .color(theme.text_primary),
                )
                .fill(theme.surface)
                .stroke(theme.border_stroke())
                .rounding(Rounding::same(theme.radius_sm()));
                if ui.add(copy_button).clicked() {
                    copy_json_clicked = true;
                }
            });

            ui.add_space(8.0);
            ui.add(
                TextEdit::multiline(&mut theme_import_input)
                    .hint_text(t.import_json_placeholder)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .text_color(theme.text_primary),
            );
            ui.add_space(6.0);
            let import_button = Button::new(
                RichText::new(t.import_json)
                    .size(12.5)
                    .color(theme.text_primary),
            )
            .fill(theme.surface)
            .stroke(theme.border_stroke())
            .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(import_button).clicked() {
                import_json_clicked = true;
            }
        });

        ui.add_space(12.0);
        if ui
            .add(
                Button::new(
                    RichText::new(t.reset_theme)
                        .size(13.0)
                        .color(theme.text_muted),
                )
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm())),
            )
            .clicked()
        {
            reset_clicked = true;
        }

        self.theme_name_input = theme_name_input;
        self.theme_import_input = theme_import_input;

        if let Some(index) = delete_custom_index {
            if index < self.config.custom_themes.len() {
                let removed = self.config.custom_themes.remove(index);
                if theme.name == removed.name || theme == removed {
                    theme = Theme::mellow_dark();
                    changed = true;
                }
            }
            self.theme_status = Some(t.theme_deleted.to_owned());
        }
        if let Some(custom) = selected_custom {
            theme = custom;
            changed = true;
        }
        if reset_clicked {
            theme = Theme::mellow_dark();
            changed = true;
        }
        if save_theme_clicked {
            let name = self.theme_name_input.trim().to_owned();
            if name.is_empty() {
                self.theme_status = Some(t.theme_name_required.to_owned());
            } else {
                theme.sanitize();
                let mut saved = theme.clone();
                saved.name = name;
                if let Some(existing) = self
                    .config
                    .custom_themes
                    .iter_mut()
                    .find(|custom| custom.name == saved.name)
                {
                    *existing = saved.clone();
                } else {
                    self.config.custom_themes.push(saved.clone());
                }
                theme = saved;
                changed = true;
                self.theme_status = Some(t.theme_saved.to_owned());
            }
        }
        if import_json_clicked {
            match serde_json::from_str::<Theme>(&self.theme_import_input) {
                Ok(mut imported) => {
                    imported.sanitize();
                    let name = imported.name.clone();
                    if let Some(existing) = self
                        .config
                        .custom_themes
                        .iter_mut()
                        .find(|custom| custom.name == name)
                    {
                        *existing = imported.clone();
                    } else {
                        self.config.custom_themes.push(imported.clone());
                    }
                    theme = imported;
                    changed = true;
                    self.theme_import_input.clear();
                    self.theme_status = Some(t.theme_imported.replace("{name}", &name));
                }
                Err(err) => {
                    self.theme_status = Some(
                        t.theme_import_failed.replace("{error}", &err.to_string()),
                    );
                }
            }
        }
        if copy_json_clicked {
            if let Ok(json) = serde_json::to_string_pretty(&theme) {
                ui.ctx().copy_text(json);
                self.theme_status = Some(t.theme_json_copied.to_owned());
            }
        }

        if changed {
            theme.sanitize();
            self.theme = theme;
            crate::theme::apply_theme(ui.ctx(), &self.theme);
            self.persist_config();
        } else if delete_custom_index.is_some() {
            self.persist_config();
        } else if self.theme != theme_snapshot {
            self.theme = theme_snapshot;
        }

        if let Some(status) = self.theme_status.clone() {
            ui.add_space(6.0);
            ui.add(
                Label::new(
                    RichText::new(status)
                        .size(12.5)
                        .color(self.theme.text_muted),
                )
                .selectable(false),
            );
        }

        let cache_theme = self.theme.clone();
        let total_bytes = self
            .cache_sc_bytes
            .saturating_add(self.cache_yt_bytes)
            .saturating_add(self.cache_covers_bytes);
        let breakdown = t
            .cache_breakdown
            .replace("{sc}", &format_mb(self.cache_sc_bytes, t.mb_unit))
            .replace("{yt}", &format_mb(self.cache_yt_bytes, t.mb_unit))
            .replace("{covers}", &format_mb(self.cache_covers_bytes, t.mb_unit))
            .replace("{total}", &format_mb(total_bytes, t.mb_unit));
        let cache_status = self.cache_action_status.clone();
        let mut clear_cache_clicked = false;
        let mut dismiss_cache_progress: Option<String> = None;

        ui.add_space(18.0);
        ui.label(
            RichText::new(t.cache)
                .size(15.0)
                .strong()
                .color(cache_theme.text_primary),
        );
        ui.add_space(8.0);
        Frame::none()
            .fill(cache_theme.surface)
            .stroke(cache_theme.border_stroke())
            .rounding(Rounding::same(cache_theme.radius_md()))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(breakdown)
                        .size(13.0)
                        .color(cache_theme.text_primary),
                );
                if !self.cache_progress.is_empty() {
                    ui.add_space(8.0);
                    dismiss_cache_progress = cache_progress_rows_ui(
                        ui,
                        &cache_theme,
                        &self.cache_progress,
                    );
                }
                ui.add_space(8.0);
                let clear_button = Button::new(
                    RichText::new(t.clear_all_cache)
                        .size(12.5)
                        .color(Color32::WHITE),
                )
                .fill(cache_theme.danger)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(cache_theme.radius_sm()));
                if ui.add(clear_button).clicked() {
                    clear_cache_clicked = true;
                }
                if let Some(status) = cache_status.as_deref() {
                    ui.add_space(6.0);
                    ui.add(
                        Label::new(
                            RichText::new(status)
                                .size(12.5)
                                .color(cache_theme.text_muted),
                        )
                        .selectable(false),
                    );
                }
            });

        if clear_cache_clicked {
            self.clear_all_cache_action();
        }
        if let Some(track_id) = dismiss_cache_progress {
            self.dismiss_cache_progress(&track_id);
        }
        if let Some(language) = new_language {
            self.set_language(language);
        }
    }

    fn playlists_tab_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(system) = self
            .selected_playlist_id
            .as_deref()
            .and_then(SystemPlaylist::from_id)
        {
            if system.visible(&self.config) {
                self.system_playlist_detail_ui(ui, system);
                return;
            }
            self.selected_playlist_id = None;
        }
        let selected_index = self
            .selected_playlist_id
            .as_deref()
            .and_then(|id| self.playlists.iter().position(|playlist| playlist.id == id));
        if let Some(index) = selected_index {
            let open_started = self.playlist_open_started.take();
            let frame_start = Instant::now();
            self.playlist_detail_ui(ui, index);
            if self.debug_perf {
                if let Some(started) = open_started {
                    eprintln!(
                        "[nmb][perf] open playlist: {:.2} ms, cached textures: {}",
                        started.elapsed().as_secs_f64() * 1000.0,
                        self.cached_texture_count()
                    );
                } else {
                    let elapsed = frame_start.elapsed();
                    if elapsed > Duration::from_millis(4) {
                        eprintln!(
                            "[nmb][perf] playlist frame: {:.2} ms, cached textures: {}",
                            elapsed.as_secs_f64() * 1000.0,
                            self.cached_texture_count()
                        );
                    }
                }
            }
        } else {
            self.selected_playlist_id = None;
            self.playlist_grid_ui(ui);
        }
    }

    /// Виртуальный системный плейлист Liked / Cached.
    fn system_playlist_detail_ui(&mut self, ui: &mut egui::Ui, system: SystemPlaylist) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let tracks = self.smart_playlist_tracks(system);
        let mut back_clicked = false;
        let mut play_all_clicked = false;
        let mut shuffle_clicked = false;
        let mut hide_clicked = false;

        let back_label = t
            .back
            .trim_start_matches(|ch: char| ch == '←' || ch == ' ')
            .trim();
        let back_button = Button::new(
            RichText::new(format!("< {back_label}"))
                .size(13.0)
                .color(theme.text_muted),
        )
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(theme.radius_sm()));
        if ui.add(back_button).clicked() {
            back_clicked = true;
        }
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            let cover_size = 108.0_f32;
            let (cover_rect, _) = ui.allocate_exact_size(
                egui::vec2(cover_size, cover_size),
                Sense::hover(),
            );
            paint_cover_rect(ui, cover_rect, None, &theme, system.glyph(), 40.0);
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.add(
                    Label::new(
                        RichText::new(system.title(t))
                            .size(28.0)
                            .strong()
                            .color(theme.text_primary),
                    )
                    .truncate(),
                );
                let count_label = t
                    .tracks_count
                    .replace("{count}", &tracks.len().to_string());
                ui.add(
                    Label::new(
                        RichText::new(count_label)
                            .size(13.0)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let play_all_button = Button::new(
                        RichText::new(t.play_all)
                            .size(13.0)
                            .color(Color32::WHITE),
                    )
                    .fill(theme.accent)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(play_all_button).clicked() {
                        play_all_clicked = true;
                    }
                    let shuffle_button = Button::new(
                        RichText::new(t.shuffle)
                            .size(13.0)
                            .color(theme.text_primary),
                    )
                    .fill(theme.surface)
                    .stroke(theme.border_stroke())
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(shuffle_button).clicked() {
                        shuffle_clicked = true;
                    }
                    let hide_button = Button::new(
                        RichText::new(t.hide)
                            .size(12.5)
                            .color(theme.text_muted),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(hide_button).clicked() {
                        hide_clicked = true;
                    }
                });
            });
        });

        if back_clicked {
            self.selected_playlist_id = None;
            self.playlist_status = None;
            return;
        }
        if hide_clicked {
            self.hide_system_playlist(system);
            return;
        }
        if play_all_clicked {
            self.play_system_playlist_from_start(system, false);
        }
        if shuffle_clicked {
            self.play_system_playlist_from_start(system, true);
        }

        if let Some(status) = self.playlist_status.clone() {
            ui.add_space(6.0);
            ui.add(
                Label::new(
                    RichText::new(status)
                        .size(12.5)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        }
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);

        if tracks.is_empty() {
            empty_state(ui, t.playlist_empty);
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        let mut cover_loader = PlaylistCoverLoader {
            cache_dir: &cache_dir,
            art_cache: &self.art_cache,
            art_pending: &mut self.art_pending,
            art_req_tx: &self.art_req_tx,
            art_requests_this_frame: &mut self.art_requests_this_frame,
        };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                actions = render_search_rows(
                    ui,
                    &theme,
                    language,
                    &mut cover_loader,
                    &tracks,
                    current_source.as_ref(),
                    is_playing,
                    false,
                );
            });

        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = tracks.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.playlist_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = tracks.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = tracks.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.queue {
            if let Some(track) = tracks.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                let status = t.status_added_to_queue.to_owned();
                self.playlist_status = Some(status.clone());
                self.queue_status = Some(status);
            }
        } else if let Some(index) = actions.play {
            if index < tracks.len() {
                self.playlist_playback_id = Some(system.id().to_owned());
                self.playlist_status = None;
                self.play_track_from_vec(tracks, index);
            }
        }
    }

    /// Экран сетки карточек всех плейлистов (+ виртуальные Liked/Cached).
    fn playlist_grid_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let mut create_clicked = false;
        let mut submitted = false;

        ui.horizontal(|ui| {
            ui.add(
                Label::new(
                    RichText::new(t.tab_playlists)
                        .size(18.0)
                        .strong()
                        .color(theme.text_primary),
                )
                .selectable(false),
            );
            ui.add_space(8.0);
            let input = ui.add(
                TextEdit::singleline(&mut self.playlist_name_input)
                    .hint_text(t.search_playlists)
                    .desired_width(240.0)
                    .text_color(theme.text_primary),
            );
            submitted = input.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let create_button = Button::new(
                RichText::new(t.create_playlist)
                    .size(13.0)
                    .color(Color32::WHITE),
            )
            .fill(theme.accent)
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(create_button).clicked() {
                create_clicked = true;
            }
        });

        if create_clicked || submitted {
            let name = self.playlist_name_input.trim().to_owned();
            if name.is_empty() {
                self.playlist_status = Some(t.playlist_name_required.to_owned());
            } else {
                let id = self.new_playlist_id();
                self.playlists.push(Playlist {
                    id: id.clone(),
                    name,
                    tracks: Vec::new(),
                    ..Default::default()
                });
                self.selected_playlist_id = Some(id);
                self.playlist_rename_input = None;
                self.playlist_name_input.clear();
                self.playlist_status = None;
                self.save_playlists();
                return;
            }
        }

        if let Some(status) = self.playlist_status.clone() {
            ui.add_space(6.0);
            ui.add(
                Label::new(
                    RichText::new(status)
                        .size(12.5)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        }
        ui.add_space(12.0);

        let mut items: Vec<PlaylistGridItem> = Vec::new();
        for system in SystemPlaylist::all() {
            if system.visible(&self.config) {
                items.push(PlaylistGridItem::System(system));
            }
        }
        for index in 0..self.playlists.len() {
            items.push(PlaylistGridItem::User(index));
        }
        if items.is_empty() {
            empty_state(ui, t.playlists_empty);
            return;
        }

        let card_w = 176.0_f32;
        let card_h = 228.0_f32;
        let gap = 16.0_f32;
        let columns = (((ui.available_width() + gap) / (card_w + gap)).floor() as usize).max(1);
        let row_height = card_h + gap;
        let total_rows = items.len().div_ceil(columns);
        let mut open_item: Option<PlaylistGridItem> = None;
        let mut hide_system: Option<SystemPlaylist> = None;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_height, total_rows, |ui, row_range| {
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                for row_index in row_range {
                    ui.horizontal(|ui| {
                        for col_index in 0..columns {
                            let index = row_index * columns + col_index;
                            if index >= items.len() {
                                break;
                            }
                            let item = items[index];
                            let (name, track_count, cover, placeholder) = match item {
                                PlaylistGridItem::System(system) => (
                                    system.title(t).to_owned(),
                                    self.smart_playlist_count(system),
                                    None,
                                    system.glyph(),
                                ),
                                PlaylistGridItem::User(playlist_index) => {
                                    let cover = self
                                        .playlist_cover_texture(playlist_index, covers::COVER_THUMB_SIZE);
                                    let Some(playlist) = self.playlists.get(playlist_index) else {
                                        continue;
                                    };
                                    (
                                        playlist.name.clone(),
                                        playlist.tracks.len(),
                                        cover,
                                        "♪",
                                    )
                                }
                            };
                            let predicted = egui::Rect::from_min_size(
                                ui.cursor().min,
                                egui::vec2(card_w, card_h),
                            );
                            let hovered = ui.rect_contains_pointer(predicted);
                            let card_stroke = if hovered {
                                Stroke::new(theme.border_width.max(1.5_f32), theme.accent)
                            } else {
                                theme.border_stroke()
                            };
                            let frame_response = Frame::none()
                                .fill(if hovered { theme.hover() } else { theme.surface })
                                .stroke(card_stroke)
                                .rounding(Rounding::same(theme.radius_md()))
                                .inner_margin(Margin::same(10.0))
                                .show(ui, |ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(card_w - 20.0, card_h - 20.0),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.spacing_mut().item_spacing = egui::vec2(0.0, 5.0);
                                            let (cover_rect, _) = ui.allocate_exact_size(
                                                egui::vec2(card_w - 20.0, card_w - 20.0),
                                                Sense::hover(),
                                            );
                                            paint_cover_rect(
                                                ui,
                                                cover_rect,
                                                cover.as_ref(),
                                                &theme,
                                                placeholder,
                                                34.0,
                                            );
                                            ui.add_space(5.0);
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&name)
                                                        .size(13.5)
                                                        .strong()
                                                        .color(theme.text_primary),
                                                )
                                                .truncate(),
                                            );
                                            let count_label = t
                                                .tracks_count
                                                .replace("{count}", &track_count.to_string());
                                            ui.add(
                                                Label::new(
                                                    RichText::new(count_label)
                                                        .size(11.5)
                                                        .color(theme.text_muted),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                });
                            let response = ui
                                .interact(
                                    frame_response.response.rect,
                                    ui.make_persistent_id(("playlist_card", index)),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if let PlaylistGridItem::System(system) = item {
                                response.context_menu(|ui| {
                                    if menu_item(ui, &theme, t.hide) {
                                        hide_system = Some(system);
                                        ui.close_menu();
                                    }
                                });
                            }
                            if response.clicked() {
                                open_item = Some(item);
                            }
                        }
                    });
                }
            });

        if let Some(system) = hide_system {
            self.hide_system_playlist(system);
        }
        if let Some(item) = open_item {
            match item {
                PlaylistGridItem::System(system) => {
                    self.selected_playlist_id = Some(system.id().to_owned());
                    self.playlist_rename_input = None;
                    self.playlist_status = None;
                    self.playlist_open_started = Some(Instant::now());
                }
                PlaylistGridItem::User(index) => {
                    if let Some(id) = self.playlists.get(index).map(|playlist| playlist.id.clone()) {
                        self.selected_playlist_id = Some(id);
                        self.playlist_rename_input = None;
                        self.playlist_status = None;
                        self.playlist_open_started = Some(Instant::now());
                    }
                }
            }
        }
    }

    /// Полноценный экран открытого плейлиста.
    fn playlist_detail_ui(&mut self, ui: &mut egui::Ui, playlist_index: usize) {
        if playlist_index >= self.playlists.len() {
            self.selected_playlist_id = None;
            return;
        }
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let mut back_clicked = false;

        let back_label = t
            .back
            .trim_start_matches(|ch: char| ch == '←' || ch == ' ')
            .trim();
        let back_button = Button::new(
            RichText::new(format!("< {back_label}"))
                .size(13.0)
                .color(theme.text_muted),
        )
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(theme.radius_sm()));
        if ui.add(back_button).clicked() {
            back_clicked = true;
        }
        ui.add_space(8.0);

        // Компактное превью шапки грузится асинхронно через фоновый воркер.
        let cover = self.playlist_cover_texture(playlist_index, covers::COVER_THUMB_SIZE);
        let mut play_all_clicked = false;
        let mut shuffle_clicked = false;
        let mut rename_clicked = false;
        let mut delete_clicked = false;
        let mut rename_input = self.playlist_rename_input.clone();
        let mut save_rename = false;
        let mut cancel_rename = false;

        ui.horizontal(|ui| {
            let cover_size = 108.0_f32;
            let (cover_rect, _) = ui.allocate_exact_size(
                egui::vec2(cover_size, cover_size),
                Sense::hover(),
            );
            paint_cover_rect(ui, cover_rect, cover.as_ref(), &theme, "♫", 40.0);
            ui.add_space(12.0);

            ui.vertical(|ui| {
                if let Some(input) = rename_input.as_mut() {
                    ui.horizontal(|ui| {
                        let response = ui.add(
                            TextEdit::singleline(input)
                                .desired_width(280.0)
                                .text_color(theme.text_primary),
                        );
                        let enter = response.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let save_button = Button::new(
                            RichText::new(t.save).size(12.5).color(Color32::WHITE),
                        )
                        .fill(theme.accent)
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(save_button).clicked() || enter {
                            save_rename = true;
                        }
                        let cancel_button = Button::new(
                            RichText::new(t.cancel)
                                .size(12.5)
                                .color(theme.text_muted),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(cancel_button).clicked() {
                            cancel_rename = true;
                        }
                    });
                } else {
                    ui.add(
                        Label::new(
                            RichText::new(&self.playlists[playlist_index].name)
                                .size(28.0)
                                .strong()
                                .color(theme.text_primary),
                        )
                        .truncate(),
                    );
                }

                let count_label = t.tracks_count.replace(
                    "{count}",
                    &self.playlists[playlist_index].tracks.len().to_string(),
                );
                ui.add(
                    Label::new(
                        RichText::new(count_label)
                            .size(13.0)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let play_all_button = Button::new(
                        RichText::new(t.play_all)
                            .size(13.0)
                            .color(Color32::WHITE),
                    )
                    .fill(theme.accent)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(play_all_button).clicked() {
                        play_all_clicked = true;
                    }

                    let shuffle_button = Button::new(
                        RichText::new(t.shuffle)
                            .size(13.0)
                            .color(theme.text_primary),
                    )
                    .fill(theme.surface)
                    .stroke(theme.border_stroke())
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(shuffle_button).clicked() {
                        shuffle_clicked = true;
                    }

                    let rename_button = Button::new(
                        RichText::new(t.rename)
                            .size(12.5)
                            .color(theme.text_muted),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(rename_button).clicked() {
                        rename_clicked = true;
                    }

                    let delete_button = Button::new(
                        RichText::new(t.delete)
                            .size(12.5)
                            .color(theme.danger),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(delete_button).clicked() {
                        delete_clicked = true;
                    }
                });
            });
        });

        if back_clicked {
            self.selected_playlist_id = None;
            self.playlist_rename_input = None;
            self.playlist_status = None;
            return;
        }
        if play_all_clicked {
            if let Some(id) = self.playlists.get(playlist_index).map(|p| p.id.clone()) {
                self.play_playlist_from_start(&id, false);
            }
        }
        if shuffle_clicked {
            if let Some(id) = self.playlists.get(playlist_index).map(|p| p.id.clone()) {
                self.play_playlist_from_start(&id, true);
            }
        }
        if rename_clicked {
            self.playlist_rename_input = Some(
                self.playlists[playlist_index].name.clone(),
            );
        }
        if save_rename {
            let name = rename_input
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_owned();
            if name.is_empty() {
                self.playlist_status = Some(t.playlist_name_required.to_owned());
            } else {
                if let Some(current) = self.playlists.get_mut(playlist_index) {
                    current.name = name;
                }
                self.playlist_rename_input = None;
                self.playlist_status = None;
                self.save_playlists();
            }
        }
        if cancel_rename {
            self.playlist_rename_input = None;
        }
        if delete_clicked {
            if playlist_index < self.playlists.len() {
                let removed = self.playlists.remove(playlist_index);
                if self.playlist_playback_id.as_deref() == Some(removed.id.as_str()) {
                    self.playlist_playback_id = None;
                }
            }
            self.selected_playlist_id = None;
            self.playlist_rename_input = None;
            self.playlist_status = None;
            self.save_playlists();
            return;
        }

        if let Some(status) = self.playlist_status.clone() {
            ui.add_space(6.0);
            ui.add(
                Label::new(
                    RichText::new(status)
                        .size(12.5)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        }
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);

        let track_count = self.playlists[playlist_index].tracks.len();
        if track_count == 0 {
            empty_state(ui, t.playlist_empty);
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        let tracks_slice = &self.playlists[playlist_index].tracks;
        let mut cover_loader = PlaylistCoverLoader {
            cache_dir: &cache_dir,
            art_cache: &self.art_cache,
            art_pending: &mut self.art_pending,
            art_req_tx: &self.art_req_tx,
            art_requests_this_frame: &mut self.art_requests_this_frame,
        };
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 44.0, track_count, |ui, row_range| {
                actions = render_playlist_detail_rows(
                    ui,
                    &theme,
                    language,
                    tracks_slice,
                    current_source.as_ref(),
                    is_playing,
                    &mut cover_loader,
                    row_range,
                );
            });

        if let Some((from, to)) = actions.reorder {
            let mut changed = false;
            if let Some(current) = self.playlists.get_mut(playlist_index) {
                if from < current.tracks.len() && from != to {
                    let track = current.tracks.remove(from);
                    let insert_at = to.min(current.tracks.len());
                    current.tracks.insert(insert_at, track);
                    changed = true;
                }
            }
            if changed {
                self.save_playlists();
            }
            return;
        }
        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = actions.play {
            if let Some(id) = self.playlists.get(playlist_index).map(|p| p.id.clone()) {
                self.playlist_playback_id = Some(id);
            }
            self.select_track_from(TrackList::Playlist, index);
            self.playlist_status = None;
        } else if let Some(index) = actions.queue {
            if let Some(track) = self
                .playlists
                .get(playlist_index)
                .and_then(|playlist| playlist.tracks.get(index).cloned())
            {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                let status = t.status_added_to_queue.to_owned();
                self.playlist_status = Some(status.clone());
                self.queue_status = Some(status);
            }
        } else if let Some(index) = actions.move_up {
            if index > 0 {
                if let Some(current) = self.playlists.get_mut(playlist_index) {
                    current.tracks.swap(index, index - 1);
                }
                self.save_playlists();
            }
        } else if let Some(index) = actions.move_down {
            if index + 1 < track_count {
                if let Some(current) = self.playlists.get_mut(playlist_index) {
                    current.tracks.swap(index, index + 1);
                }
                self.save_playlists();
            }
        } else if let Some(index) = actions.remove_from_cache {
            if let Some(track) = self
                .playlists
                .get(playlist_index)
                .and_then(|playlist| playlist.tracks.get(index).cloned())
            {
                let status = self.remove_cached_track(&track);
                self.playlist_status = Some(status);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = self
                .playlists
                .get(playlist_index)
                .and_then(|playlist| playlist.tracks.get(index).cloned())
            {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self
                .playlists
                .get(playlist_index)
                .and_then(|playlist| playlist.tracks.get(index).cloned())
            {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.remove {
            if let Some(current) = self.playlists.get_mut(playlist_index) {
                if index < current.tracks.len() {
                    current.tracks.remove(index);
                }
            }
            self.save_playlists();
        }
    }

    fn history_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme.clone();
        let language = self.config.language;
        let t = i18n::tr(language);
        let mut clear_clicked = false;
        ui.horizontal(|ui| {
            ui.add(
                Label::new(
                    RichText::new(
                        t.history_count
                            .replace("{count}", &self.history.len().to_string()),
                    )
                    .size(13.0)
                    .color(theme.text_muted),
                )
                .selectable(false),
            );
            let clear_button = Button::new(
                RichText::new(t.clear_history)
                    .size(12.5)
                    .color(theme.text_muted),
            )
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(clear_button).clicked() {
                clear_clicked = true;
            }
        });
        if clear_clicked {
            self.history.clear();
            if let Err(err) = storage::save_history(&self.history) {
                eprintln!("[nmb] не удалось сохранить историю: {err}");
            }
        }
        ui.add_space(12.0);

        if self.history.is_empty() {
            empty_state(ui, t.history_empty);
            return;
        }

        let mut display = self.history.clone();
        display.reverse();
        let display_len = display.len();
        let current_source = self.current_track().map(|track| track.source.clone());
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                actions = render_track_rows(
                    ui,
                    &theme,
                    language,
                    &cache_dir,
                    &display,
                    current_source.as_ref(),
                    self.player.is_playing,
                );
            });

        if let Some(artist) = actions.artist {
            self.open_artist(artist, ui.ctx());
            return;
        }
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = display.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.cache_action_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = display.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.like {
            if let Some(track) = display.get(index).cloned() {
                self.toggle_liked_track(&track);
            }
        } else if let Some(index) = actions.queue {
            if let Some(track) = display.get(index).cloned() {
                if !self.queue.iter().any(|item| item.source == track.source) {
                    self.queue.push(track);
                }
                self.queue_status = Some(t.status_added_to_queue.to_owned());
            }
        } else if let Some(index) = actions.play {
            if index < display_len {
                let original_index = display_len - 1 - index;
                self.select_track_from(TrackList::History, original_index);
            }
        }
    }

    fn playlist_add_dialog(&mut self, ctx: &egui::Context) {
        let Some(track) = self.playlist_add_track.clone() else {
            return;
        };
        let theme = self.theme.clone();
        let t = i18n::tr(self.config.language);
        let mut close = false;
        let mut add_to_id: Option<String> = None;
        let mut create_new = false;

        let playlists = &self.playlists;
        let name_input = &mut self.playlist_name_input;
        let dialog_width = 360.0_f32;
        let content_width = dialog_width - 32.0;
        let dialog_frame = Frame::none()
            .fill(theme.bg_secondary)
            .stroke(theme.border_stroke())
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::same(16.0));

        egui::Window::new(t.dialog_add_to_playlist)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(dialog_width)
            .min_width(dialog_width)
            .max_width(dialog_width)
            .frame(dialog_frame)
            .show(ctx, |ui| {
                ui.set_width(content_width);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    // Шапка: заголовок слева, кнопка закрытия справа.
                    ui.horizontal(|ui| {
                        ui.add(
                            Label::new(
                                RichText::new(t.dialog_add_to_playlist)
                                    .size(17.0)
                                    .strong()
                                    .color(theme.text_primary),
                            )
                            .selectable(false),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let close_button = Button::new(
                                RichText::new("×")
                                    .size(16.0)
                                    .color(theme.text_muted),
                            )
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add(close_button)
                                .on_hover_text(t.close)
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });

                    ui.add_space(4.0);
                    ui.add(
                        Label::new(
                            RichText::new(&track.title)
                                .size(12.5)
                                .color(theme.text_muted),
                        )
                        .selectable(false)
                        .truncate(),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(&track.artist)
                                .size(12.0)
                                .color(theme.text_muted),
                        )
                        .selectable(false)
                        .truncate(),
                    );
                    ui.add_space(10.0);

                    if playlists.is_empty() {
                        Frame::none()
                            .fill(theme.surface)
                            .stroke(theme.border_stroke())
                            .rounding(Rounding::same(theme.radius_md()))
                            .inner_margin(Margin::same(12.0))
                            .show(ui, |ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(t.playlist_dialog_empty)
                                            .size(12.5)
                                            .color(theme.text_muted),
                                    )
                                    .selectable(false),
                                );
                            });
                    } else {
                        ScrollArea::vertical()
                            .max_height(220.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = theme.item_spacing;
                                for playlist in playlists {
                                    let already = playlist
                                        .tracks
                                        .iter()
                                        .any(|item| item.source == track.source);
                                    let (rect, response) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 40.0),
                                        Sense::click(),
                                    );
                                    let rounding = Rounding::same(theme.radius_md());
                                    let painter = ui.painter_at(rect);
                                    painter.rect_filled(
                                        rect,
                                        rounding,
                                        if response.hovered() {
                                            theme.hover()
                                        } else {
                                            theme.surface
                                        },
                                    );
                                    if theme.border_width > 0.0 {
                                        painter.rect_stroke(
                                            rect,
                                            rounding,
                                            theme.border_stroke(),
                                        );
                                    }
                                    let pad_x = theme.spacing.max(8.0);
                                    let pad_y = (theme.spacing * 0.5).max(4.0);
                                    let inner_rect =
                                        rect.shrink2(egui::vec2(pad_x, pad_y));
                                    ui.scope_builder(
                                        egui::UiBuilder::new().max_rect(inner_rect),
                                        |ui| {
                                            ui.horizontal(|ui| {
                                                ui.set_min_height(inner_rect.height());
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(&playlist.name)
                                                            .size(13.0)
                                                            .color(theme.text_primary),
                                                    )
                                                    .selectable(false)
                                                    .truncate(),
                                                );
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if already {
                                                            ui.add(
                                                                Label::new(
                                                                    RichText::new(format!(
                                                                        "✓ {}",
                                                                        t.added
                                                                    ))
                                                                    .size(12.0)
                                                                    .color(theme.text_muted),
                                                                )
                                                                .selectable(false),
                                                            );
                                                        } else {
                                                            ui.add(
                                                                Label::new(
                                                                    RichText::new(format!(
                                                                        "+ {}",
                                                                        t.add
                                                                    ))
                                                                    .size(12.0)
                                                                    .color(theme.accent),
                                                                )
                                                                .selectable(false),
                                                            );
                                                        }
                                                    },
                                                );
                                            });
                                        },
                                    );
                                    let response = response.on_hover_cursor(if already {
                                        CursorIcon::Default
                                    } else {
                                        CursorIcon::PointingHand
                                    });
                                    if !already && response.clicked() {
                                        add_to_id = Some(playlist.id.clone());
                                    }
                                }
                            });
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(10.0);

                    let input_response = ui.add(
                        TextEdit::singleline(name_input)
                            .hint_text(t.new_playlist_name_placeholder)
                            .desired_width(f32::INFINITY)
                            .text_color(theme.text_primary),
                    );
                    if input_response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    {
                        create_new = true;
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let create_button = Button::new(
                            RichText::new(t.create_and_add)
                                .size(12.5)
                                .color(Color32::WHITE),
                        )
                        .fill(theme.accent)
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(create_button).clicked() {
                            create_new = true;
                        }
                        let cancel_button = Button::new(
                            RichText::new(t.cancel)
                                .size(12.5)
                                .color(theme.text_muted),
                        )
                        .fill(theme.surface)
                        .stroke(theme.border_stroke())
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(cancel_button).clicked() {
                            close = true;
                        }
                    });
                });
            });

        if let Some(id) = add_to_id {
            let mut changed = false;
            if let Some(playlist) = self.playlists.iter_mut().find(|p| p.id == id) {
                if !playlist
                    .tracks
                    .iter()
                    .any(|item| item.source == track.source)
                {
                    playlist.tracks.push(track.clone());
                    changed = true;
                }
            }
            if changed {
                self.save_playlists();
            }
            self.playlist_add_track = None;
        }
        if create_new {
            let name = self.playlist_name_input.trim().to_owned();
            let name = if name.is_empty() {
                t.playlist_default_name
                    .replace("{number}", &(self.playlists.len() + 1).to_string())
            } else {
                name
            };
            let id = self.new_playlist_id();
            self.playlists.push(Playlist {
                id: id.clone(),
                name,
                tracks: vec![track],
                ..Default::default()
            });
            self.selected_playlist_id = Some(id);
            self.playlist_name_input.clear();
            self.playlist_add_track = None;
            self.save_playlists();
        } else if close {
            self.playlist_add_track = None;
        }
    }
}

fn color_edit_row(
    ui: &mut egui::Ui,
    label: &str,
    label_color: Color32,
    color: &mut Color32,
) -> bool {
    ui.label(RichText::new(label).size(13.0).color(label_color));
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    let mut rgb = [r, g, b];
    let changed = ui.color_edit_button_srgb(&mut rgb).changed();
    if changed {
        *color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    }
    changed
}

fn rgb_edit_row(
    ui: &mut egui::Ui,
    label: &str,
    label_color: Color32,
    rgb: &mut [u8; 3],
) -> bool {
    ui.label(RichText::new(label).size(13.0).color(label_color));
    ui.color_edit_button_srgb(rgb).changed()
}

fn tab_search_input(
    ui: &mut egui::Ui,
    theme: &Theme,
    value: &mut String,
    hint: &str,
    active_input_tab: &mut Option<Tab>,
    tab: Tab,
) -> egui::Response {
    let response = Frame::none()
        .fill(theme.surface)
        .stroke(theme.border_stroke())
        .rounding(Rounding::same(theme.radius_sm()))
        .inner_margin(Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(value)
                    .hint_text(hint)
                    .frame(false)
                    .margin(Margin::ZERO)
                    .desired_width(f32::INFINITY)
                    .text_color(theme.text_primary),
            )
        })
        .inner;
    if response.has_focus() {
        *active_input_tab = Some(tab);
    } else if response.lost_focus() && *active_input_tab == Some(tab) {
        *active_input_tab = None;
    }
    response
}

fn empty_state(ui: &mut egui::Ui, message: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), ui.available_height()),
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            ui.add(
                Label::new(
                    RichText::new(message)
                        .size(15.0)
                        .color(ui.style().visuals.widgets.noninteractive.fg_stroke.color),
                )
                .selectable(false),
            );
        },
    );
}

fn render_track_rows(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cache_dir: &Path,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();
    let flags = TrackRowFlags {
        show_cover: false,
        allow_drag: false,
        show_cache_action: true,
        show_reorder_buttons: false,
        show_source_badge: false,
    };

    for (index, track) in tracks.iter().enumerate() {
        let selected = current_source.is_some_and(|source| source == &track.source);
        let cached = cache::is_track_cached(cache_dir, track);
        let row_id = ui.id().with(("simple_row", index, track.title.as_str()));
        let row_height = 44.0_f32;
        let row_rect = egui::Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(ui.available_width(), row_height),
        );
        let hovered = ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|pos| row_rect.contains(pos));
        let hover_t = anim_bool(ui.ctx(), row_id.with("hover"), hovered);
        let active_t = anim_bool(ui.ctx(), row_id.with("active"), selected);
        let indicator = if selected {
            if is_playing {
                "⏸".to_owned()
            } else {
                "▶".to_owned()
            }
        } else {
            format!("{:02}", index + 1)
        };
        let indicator_color = lerp_color(theme.text_muted, theme.accent, active_t);
        let row_fill = lerp_color(
            lerp_color(Color32::TRANSPARENT, theme.hover(), hover_t * 0.45),
            theme.active(),
            active_t,
        );

        let row_response = ui.interact(row_rect, row_id.with("row_click"), Sense::click());
        let mut play_clicked = false;
        let mut artist_clicked = false;
        let mut menu_action_taken = false;
        let mut menu_button_clicked = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(row_rect), |ui| {
            Frame::none()
                .fill(row_fill)
                .rounding(Rounding::same(theme.radius_md()))
                .inner_margin(Margin::symmetric(10.0, 5.0))
                .show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 34.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let spacing = 5.0_f32;
                            ui.spacing_mut().item_spacing.x = spacing;
                            let row_width = ui.available_width();
                            let number_col_w = 20.0_f32;
                            let duration_col_w = 38.0_f32;
                            let menu_col_w = 24.0_f32;
                            let right_w = duration_col_w + spacing + menu_col_w;
                            let title_w =
                                (row_width - number_col_w - right_w - spacing * 2.0)
                                    .max(0.0);
                            let text_h = stacked_text_height(ui, 14.0, 11.5, 1.0);
                            ui.add_sized(
                                [number_col_w, 34.0],
                                Label::new(
                                    RichText::new(indicator)
                                        .size(12.0)
                                        .strong()
                                        .color(indicator_color),
                                )
                                .selectable(false),
                            );
                            if title_w > 0.5 {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(title_w, text_h),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.set_width(title_w);
                                        ui.set_clip_rect(
                                            ui.max_rect().intersect(ui.clip_rect()),
                                        );
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        let title_response = ui.add(
                                            Label::new(
                                                RichText::new(&track.title)
                                                    .size(14.0)
                                                    .color(theme.text_primary),
                                            )
                                            .selectable(false)
                                            .truncate(),
                                        );
                                        let title_click =
                                            title_response.interact(Sense::click());
                                        if title_click.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(CursorIcon::PointingHand);
                                        }
                                        if title_click.clicked() {
                                            play_clicked = true;
                                        }
                                        let artist_response = ui.add(
                                            Label::new(
                                                RichText::new(&track.artist)
                                                    .size(11.5)
                                                    .color(theme.text_muted),
                                            )
                                            .selectable(false)
                                            .truncate(),
                                        );
                                        let artist_click =
                                            artist_response.interact(Sense::click());
                                        if artist_click.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(CursorIcon::PointingHand);
                                        }
                                        if artist_click.clicked() {
                                            artist_clicked = true;
                                        }
                                    },
                                );
                            } else {
                                ui.allocate_space(egui::vec2(0.0, text_h));
                            }
                            ui.add_sized(
                                [duration_col_w, 24.0],
                                Label::new(
                                    RichText::new(format_time(track.duration_secs))
                                        .size(11.5)
                                        .color(theme.text_muted),
                                )
                                .selectable(false),
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(menu_col_w, 24.0),
                                Layout::right_to_left(Align::Center),
                                |ui| {
                                    ui.spacing_mut().button_padding =
                                        egui::vec2(3.0, 2.0);
                                    let menu_response = ui.menu_button(
                                        RichText::new("...")
                                            .size(13.0)
                                            .color(theme.text_muted),
                                        |ui| {
                                            if track_row_menu_ui(
                                                ui,
                                                theme,
                                                t,
                                                track,
                                                index,
                                                tracks.len(),
                                                cached,
                                                flags,
                                                &mut actions,
                                            ) {
                                                menu_action_taken = true;
                                            }
                                        },
                                    );
                                    if menu_response.response.clicked() {
                                        menu_button_clicked = true;
                                    }
                                },
                            );
                        },
                    );
                });
        });
        ui.advance_cursor_after_rect(row_rect);
        row_response.context_menu(|ui| {
            if track_row_menu_ui(
                ui,
                theme,
                t,
                track,
                index,
                tracks.len(),
                cached,
                flags,
                &mut actions,
            ) {
                menu_action_taken = true;
            }
        });
        if artist_clicked {
            actions.artist = Some(track.artist.clone());
        } else if !menu_action_taken
            && !menu_button_clicked
            && actions.queue.is_none()
            && actions.add_to_playlist.is_none()
            && actions.remove_from_cache.is_none()
            && actions.like.is_none()
            && (play_clicked || row_response.clicked() || row_response.double_clicked())
        {
            actions.play = Some(index);
        }
    }

    actions
}

fn merge_row_actions(target: &mut RowActions, source: RowActions) {
    if source.play.is_some() {
        target.play = source.play;
    }
    if source.queue.is_some() {
        target.queue = source.queue;
    }
    if source.add_to_playlist.is_some() {
        target.add_to_playlist = source.add_to_playlist;
    }
    if source.remove_from_cache.is_some() {
        target.remove_from_cache = source.remove_from_cache;
    }
    if source.like.is_some() {
        target.like = source.like;
    }
    if source.artist.is_some() {
        target.artist = source.artist;
    }
    if source.move_up.is_some() {
        target.move_up = source.move_up;
    }
    if source.move_down.is_some() {
        target.move_down = source.move_down;
    }
    if source.remove.is_some() {
        target.remove = source.remove;
    }
    if source.reorder.is_some() {
        target.reorder = source.reorder;
    }
}

fn menu_item(ui: &mut egui::Ui, theme: &Theme, label: &str) -> bool {
    let button = Button::new(RichText::new(label).size(12.0).color(theme.text_primary))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(theme.radius_sm()));
    ui.add_sized([ui.available_width(), 24.0], button)
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

/// Контекстное меню строки: второстепенные действия спрятаны под `...`.
#[allow(clippy::too_many_arguments)]
fn track_row_menu_ui(
    ui: &mut egui::Ui,
    theme: &Theme,
    t: &i18n::Strings,
    track: &Track,
    index: usize,
    len: usize,
    cached: bool,
    flags: TrackRowFlags,
    actions: &mut RowActions,
) -> bool {
    let mut invoked = false;
    ui.set_min_width(170.0);
    ui.spacing_mut().item_spacing = egui::vec2(2.0, 1.0);
    if menu_item(ui, theme, t.add_to_queue_button) {
        actions.queue = Some(index);
        invoked = true;
        ui.close_menu();
    }
    if menu_item(ui, theme, t.save) {
        actions.add_to_playlist = Some(index);
        invoked = true;
        ui.close_menu();
    }
    if flags.show_reorder_buttons {
        ui.separator();
        let up_enabled = index > 0;
        if ui
            .add_enabled_ui(up_enabled, |ui| {
                menu_item(ui, theme, "^")
            })
            .inner
        {
            actions.move_up = Some(index);
            invoked = true;
            ui.close_menu();
        }
        let down_enabled = index + 1 < len;
        if ui
            .add_enabled_ui(down_enabled, |ui| {
                menu_item(ui, theme, "v")
            })
            .inner
        {
            actions.move_down = Some(index);
            invoked = true;
            ui.close_menu();
        }
    }
    if flags.allow_drag {
        if menu_item(ui, theme, t.remove_from_playlist) {
            actions.remove = Some(index);
            invoked = true;
            ui.close_menu();
        }
    }
    if cached && flags.show_cache_action {
        if menu_item(ui, theme, t.remove_from_cache) {
            actions.remove_from_cache = Some(index);
            invoked = true;
            ui.close_menu();
        }
    }
    ui.separator();
    if menu_item(ui, theme, t.like) {
        actions.like = Some(index);
        invoked = true;
        ui.close_menu();
    }
    if menu_item(ui, theme, t.copy_url) {
        let target = track_source_target(track);
        if !target.is_empty() {
            ui.ctx().copy_text(target);
        }
        invoked = true;
        ui.close_menu();
    }
    if menu_item(ui, theme, t.open_source) {
        open_track_source(track);
        invoked = true;
        ui.close_menu();
    }
    invoked
}

/// Единая строка трека: фиксированные левая и правая части, обрезка через truncate,
/// запуск по клику по строке/обложке и контекстное меню `...` / правый клик.
#[allow(clippy::too_many_arguments)]
fn draw_track_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    track: &Track,
    index: usize,
    len: usize,
    selected: bool,
    is_playing: bool,
    cached: bool,
    cover: Option<&TextureHandle>,
    flags: TrackRowFlags,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();
    let row_id = ui.id().with(("track_row", index, track.title.as_str()));
    let row_height = 44.0_f32;
    let row_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), row_height),
    );
    let hovered = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| row_rect.contains(pos));
    let hover_t = anim_bool(ui.ctx(), row_id.with("hover"), hovered);
    let active_t = anim_bool(ui.ctx(), row_id.with("active"), selected);
    let number_color = lerp_color(theme.text_muted, theme.accent, active_t);
    let row_fill = lerp_color(
        lerp_color(Color32::TRANSPARENT, theme.hover(), hover_t * 0.45),
        theme.active(),
        active_t,
    );
    let indicator = if selected && !flags.allow_drag {
        if is_playing {
            "⏸".to_owned()
        } else {
            "▶".to_owned()
        }
    } else {
        format!("{:02}", index + 1)
    };

    let row_response = ui.interact(row_rect, row_id.with("row_click"), Sense::click());
    let mut play_clicked = false;
    let mut artist_clicked = false;
    let mut menu_action_taken = false;
    let mut menu_button_clicked = false;
    let mut cover_rect_opt: Option<egui::Rect> = None;

    ui.scope_builder(egui::UiBuilder::new().max_rect(row_rect), |ui| {
        Frame::none()
            .fill(row_fill)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::symmetric(10.0, 5.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let spacing = 5.0_f32;
                        ui.spacing_mut().item_spacing.x = spacing;
                        let row_width = ui.available_width();
                        let number_col_w = 20.0_f32;
                        let cover_col_w = 28.0_f32;
                        let duration_col_w = 38.0_f32;
                        let menu_col_w = 24.0_f32;
                        let handle_combined = flags.allow_drag && flags.show_cover;
                        let left_w = if handle_combined {
                            number_col_w + spacing + cover_col_w
                        } else {
                            number_col_w
                                + if flags.show_cover {
                                    spacing + cover_col_w
                                } else {
                                    0.0
                                }
                        };
                        let right_w = duration_col_w + spacing + menu_col_w;
                        let title_w =
                            (row_width - left_w - right_w - spacing * 2.0).max(0.0);
                        let text_h = stacked_text_height(ui, 14.0, 11.5, 1.0);

                        if handle_combined {
                            let handle_w = number_col_w + spacing + cover_col_w;
                            let (handle_rect, handle_response) = ui.allocate_exact_size(
                                egui::vec2(handle_w, 32.0),
                                Sense::drag(),
                            );
                            handle_response.dnd_set_drag_payload(index);
                            if handle_response.dragged() {
                                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                            }
                            let number_rect = egui::Rect::from_min_size(
                                handle_rect.min,
                                egui::vec2(number_col_w, handle_rect.height()),
                            );
                            ui.painter().text(
                                number_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                indicator,
                                FontId::proportional(13.0),
                                number_color,
                            );
                            let cover_rect = egui::Rect::from_min_size(
                                egui::pos2(
                                    handle_rect.left() + number_col_w + spacing,
                                    handle_rect.center().y - cover_col_w * 0.5,
                                ),
                                egui::vec2(cover_col_w, cover_col_w),
                            );
                            cover_rect_opt = Some(cover_rect);
                            paint_sharp_cover_rect(
                                ui,
                                cover_rect,
                                cover,
                                theme,
                                &artist_initials(&track.artist),
                                10.0,
                            );
                        } else {
                            ui.add_sized(
                                [number_col_w, 34.0],
                                Label::new(
                                    RichText::new(indicator)
                                        .size(12.0)
                                        .strong()
                                        .color(number_color),
                                )
                                .selectable(false),
                            );
                            if flags.show_cover {
                                let (cover_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(cover_col_w, cover_col_w),
                                    Sense::hover(),
                                );
                                cover_rect_opt = Some(cover_rect);
                                paint_sharp_cover_rect(
                                    ui,
                                    cover_rect,
                                    cover,
                                    theme,
                                    &artist_initials(&track.artist),
                                    10.0,
                                );
                            }
                        }

                        if title_w > 0.5 {
                            ui.allocate_ui_with_layout(
                                egui::vec2(title_w, text_h),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.set_width(title_w);
                                    ui.set_clip_rect(
                                        ui.max_rect().intersect(ui.clip_rect()),
                                    );
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    let title_response = ui.add(
                                        Label::new(
                                            RichText::new(&track.title)
                                                .size(14.0)
                                                .color(theme.text_primary),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                    let title_click =
                                        title_response.interact(Sense::click());
                                    if title_click.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    if title_click.clicked() {
                                        play_clicked = true;
                                    }
                                    let source_short = match &track.source {
                                        TrackSource::Local(_) => "LOCAL",
                                        TrackSource::SoundCloud { .. } => "SC",
                                        TrackSource::YouTube(_) => "YT",
                                    };
                                    let artist_text = if flags.show_source_badge {
                                        format!("{} · {}", track.artist, source_short)
                                    } else {
                                        track.artist.clone()
                                    };
                                    let artist_response = ui.add(
                                        Label::new(
                                            RichText::new(artist_text)
                                                .size(11.5)
                                                .color(theme.text_muted),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                    let artist_click =
                                        artist_response.interact(Sense::click());
                                    if artist_click.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    if artist_click.clicked() {
                                        artist_clicked = true;
                                    }
                                },
                            );
                        } else {
                            ui.allocate_space(egui::vec2(0.0, text_h));
                        }

                        ui.add_sized(
                            [duration_col_w, 24.0],
                            Label::new(
                                RichText::new(format_time(track.duration_secs))
                                    .size(11.5)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );

                        ui.allocate_ui_with_layout(
                            egui::vec2(menu_col_w, 24.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.spacing_mut().button_padding =
                                    egui::vec2(3.0, 2.0);
                                let menu_response = ui.menu_button(
                                    RichText::new("...")
                                        .size(13.0)
                                        .color(theme.text_muted),
                                    |ui| {
                                        if track_row_menu_ui(
                                            ui,
                                            theme,
                                            t,
                                            track,
                                            index,
                                            len,
                                            cached,
                                            flags,
                                            &mut actions,
                                        ) {
                                            menu_action_taken = true;
                                        }
                                    },
                                );
                                if menu_response.response.clicked() {
                                    menu_button_clicked = true;
                                }
                            },
                        );
                    },
                );
            });
    });
    ui.advance_cursor_after_rect(row_rect);

    if let Some(rect) = cover_rect_opt {
        if hover_t > 0.02 && !animations_off(ui.ctx()) || hovered {
            let overlay = lerp_color(
                Color32::TRANSPARENT,
                theme.bg_secondary,
                (hover_t * 0.55).clamp(0.0, 0.55),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(
                rect,
                Rounding::same(theme.radius_sm()),
                overlay,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if selected && is_playing { "⏸" } else { "▶" },
                FontId::proportional(11.0),
                theme.text_primary,
            );
        }
    }

    row_response.context_menu(|ui| {
        if track_row_menu_ui(
            ui,
            theme,
            t,
            track,
            index,
            len,
            cached,
            flags,
            &mut actions,
        ) {
            menu_action_taken = true;
        }
    });

    if flags.allow_drag {
        let pointer = ui
            .ctx()
            .pointer_interact_pos()
            .or_else(|| ui.ctx().input(|input| input.pointer.hover_pos()));
        if let Some(pos) = pointer {
            if row_response.contains_pointer()
                && row_response.dnd_hover_payload::<usize>().is_some()
            {
                let line_y = if pos.y < row_response.rect.center().y {
                    row_response.rect.top()
                } else {
                    row_response.rect.bottom()
                };
                ui.painter().hline(
                    row_response.rect.x_range(),
                    line_y,
                    Stroke::new(2.0_f32, theme.accent),
                );
            }
        }
        if let Some(payload) = row_response.dnd_release_payload::<usize>() {
            let source_index = *payload;
            let insert_at = pointer
                .map(|pos| {
                    if pos.y < row_response.rect.center().y {
                        index
                    } else {
                        index + 1
                    }
                })
                .unwrap_or(index);
            let mut target = insert_at;
            if source_index < target {
                target -= 1;
            }
            if source_index != target && target <= len {
                actions.reorder = Some((source_index, target));
            }
        }
    }

    if artist_clicked {
        actions.artist = Some(track.artist.clone());
    } else if !menu_action_taken
        && !menu_button_clicked
        && actions.queue.is_none()
        && actions.add_to_playlist.is_none()
        && actions.remove_from_cache.is_none()
        && actions.like.is_none()
        && actions.move_up.is_none()
        && actions.move_down.is_none()
        && actions.remove.is_none()
        && (play_clicked || row_response.clicked() || row_response.double_clicked())
    {
        actions.play = Some(index);
    }

    actions
}

#[allow(clippy::too_many_arguments)]
fn render_track_rows_with_flags(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
    flags: TrackRowFlags,
    visible_range: std::ops::Range<usize>,
) -> RowActions {
    let mut actions = RowActions::default();
    let len = tracks.len();
    for index in visible_range {
        let Some(track) = tracks.get(index) else {
            continue;
        };
        let selected = current_source.is_some_and(|source| source == &track.source);
        let cached = cache::is_track_cached(cover_loader.cache_dir, track);
        let cover = cover_loader.cover_for(track);
        let row_actions = draw_track_row(
            ui,
            theme,
            language,
            track,
            index,
            len,
            selected,
            is_playing,
            cached,
            cover.as_ref(),
            flags,
        );
        merge_row_actions(&mut actions, row_actions);
    }
    actions
}

/// Строки онлайн-списков: обложка, без drag, с play/queue/add/cache.
fn render_track_list_rows(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    let flags = TrackRowFlags {
        show_cover: true,
        allow_drag: false,
        show_cache_action: true,
        show_reorder_buttons: false,
        show_source_badge: false,
    };
    let len = tracks.len();
    render_track_rows_with_flags(
        ui,
        theme,
        language,
        cover_loader,
        tracks,
        current_source,
        is_playing,
        flags,
        0..len,
    )
}

/// Строки объединённого поиска: опциональный бейдж источника (Local/SC/YT).
#[allow(clippy::too_many_arguments)]
fn render_search_rows(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
    show_source_badge: bool,
) -> RowActions {
    let flags = TrackRowFlags {
        show_cover: true,
        allow_drag: false,
        show_cache_action: true,
        show_reorder_buttons: false,
        show_source_badge,
    };
    let len = tracks.len();
    render_track_rows_with_flags(
        ui,
        theme,
        language,
        cover_loader,
        tracks,
        current_source,
        is_playing,
        flags,
        0..len,
    )
}

fn playlist_title(playlist: &SearchPlaylist) -> &str {
    match playlist {
        SearchPlaylist::Community(playlist) => playlist.title.as_str(),
        SearchPlaylist::Local { name, .. } => name.as_str(),
    }
}

fn playlist_author(playlist: &SearchPlaylist) -> Option<&str> {
    match playlist {
        SearchPlaylist::Community(playlist) => Some(playlist.author.as_str()),
        SearchPlaylist::Local { .. } => None,
    }
}

fn playlist_track_count(playlist: &SearchPlaylist) -> Option<u64> {
    match playlist {
        SearchPlaylist::Community(playlist) => playlist.track_count,
        SearchPlaylist::Local { track_count, .. } => Some(*track_count as u64),
    }
}

fn playlist_source_label(playlist: &SearchPlaylist, t: &i18n::Strings) -> &'static str {
    match playlist {
        SearchPlaylist::Community(playlist) => match playlist.source {
            PlaylistSource::YouTube => t.tab_youtube,
            PlaylistSource::SoundCloud => t.tab_soundcloud,
        },
        SearchPlaylist::Local { .. } => t.tab_local,
    }
}

fn score_playlist_title(title: &str, query: &str) -> i32 {
    if query.is_empty() {
        return 0;
    }
    let title = title.to_lowercase();
    let score = search_field_rank(&title, query, 100, 70, 45, 20);
    if score > 0 {
        return score;
    }
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if !tokens.is_empty()
        && tokens
            .iter()
            .all(|token| title.contains(token) || fuzzy_subsequence(&title, token))
    {
        10 + tokens.len() as i32 * 2
    } else {
        0
    }
}

/// Строки объединённого поиска: треки и плейлисты в одной сетке.
#[allow(clippy::too_many_arguments)]
fn render_search_items(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    items: &[SearchItem],
    current_source: Option<&TrackSource>,
    is_playing: bool,
    show_source_badge: bool,
) -> (RowActions, Option<SearchPlaylist>) {
    let flags = TrackRowFlags {
        show_cover: true,
        allow_drag: false,
        show_cache_action: true,
        show_reorder_buttons: false,
        show_source_badge,
    };
    let track_len = items
        .iter()
        .filter(|item| matches!(item, SearchItem::Track(_)))
        .count();
    let mut actions = RowActions::default();
    let mut open_playlist = None;
    let mut track_index = 0usize;
    for (row_index, item) in items.iter().enumerate() {
        match item {
            SearchItem::Track(track) => {
                let selected =
                    current_source.is_some_and(|source| source == &track.source);
                let cached = cache::is_track_cached(cover_loader.cache_dir, track);
                let cover = cover_loader.cover_for(track);
                let row_actions = draw_track_row(
                    ui,
                    theme,
                    language,
                    track,
                    track_index,
                    track_len,
                    selected,
                    is_playing,
                    cached,
                    cover.as_ref(),
                    flags,
                );
                merge_row_actions(&mut actions, row_actions);
                track_index += 1;
            }
            SearchItem::Playlist(playlist) => {
                if draw_search_playlist_row(
                    ui,
                    theme,
                    language,
                    cover_loader,
                    playlist,
                    row_index,
                ) {
                    open_playlist = Some(playlist.clone());
                }
            }
        }
    }
    (actions, open_playlist)
}

fn draw_search_playlist_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    playlist: &SearchPlaylist,
    row_index: usize,
) -> bool {
    let t = i18n::tr(language);
    let row_id = ui.id().with((
        "search_playlist_row",
        row_index,
        playlist_title(playlist),
    ));
    let row_height = 44.0_f32;
    let row_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), row_height),
    );
    let hovered = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| row_rect.contains(pos));
    let hover_t = anim_bool(ui.ctx(), row_id.with("hover"), hovered);
    let row_fill = lerp_color(Color32::TRANSPARENT, theme.hover(), hover_t * 0.45);
    let response = ui
        .interact(row_rect, row_id.with("row_click"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    ui.scope_builder(egui::UiBuilder::new().max_rect(row_rect), |ui| {
        Frame::none()
            .fill(row_fill)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::symmetric(10.0, 5.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let spacing = 5.0_f32;
                        ui.spacing_mut().item_spacing.x = spacing;
                        let row_width = ui.available_width();
                        let number_col_w = 20.0_f32;
                        let cover_col_w = 28.0_f32;
                        let duration_col_w = 38.0_f32;
                        let menu_col_w = 24.0_f32;
                        let left_w = number_col_w + spacing + cover_col_w;
                        let right_w = duration_col_w + spacing + menu_col_w;
                        let title_w =
                            (row_width - left_w - right_w - spacing * 2.0).max(0.0);
                        let text_h = stacked_text_height(ui, 14.0, 11.5, 1.0);

                        ui.add_sized(
                            [number_col_w, 34.0],
                            Label::new(
                                RichText::new("≡")
                                    .size(12.0)
                                    .strong()
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                        let (cover_rect, _) = ui.allocate_exact_size(
                            egui::vec2(cover_col_w, cover_col_w),
                            Sense::hover(),
                        );
                        match playlist {
                            SearchPlaylist::Community(playlist) => {
                                let covers =
                                    community_cover_textures(playlist, cover_loader);
                                paint_community_collage(
                                    ui,
                                    cover_rect,
                                    &covers,
                                    theme,
                                    &artist_initials(&playlist.title),
                                );
                            }
                            SearchPlaylist::Local { cover_track, .. } => {
                                let cover = cover_track
                                    .as_ref()
                                    .and_then(|track| cover_loader.cover_for(track));
                                paint_sharp_cover_rect(
                                    ui,
                                    cover_rect,
                                    cover.as_ref(),
                                    theme,
                                    "♪",
                                    11.0,
                                );
                            }
                        }

                        if title_w > 0.5 {
                            ui.allocate_ui_with_layout(
                                egui::vec2(title_w, text_h),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.set_width(title_w);
                                    ui.set_clip_rect(
                                        ui.max_rect().intersect(ui.clip_rect()),
                                    );
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.add(
                                        Label::new(
                                            RichText::new(playlist_title(playlist))
                                                .size(14.0)
                                                .color(theme.text_primary),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                    let mut meta = String::new();
                                    if let Some(author) = playlist_author(playlist)
                                        .map(str::trim)
                                        .filter(|author| !author.is_empty())
                                    {
                                        meta.push_str(author);
                                        meta.push_str(" · ");
                                    }
                                    if let Some(count) = playlist_track_count(playlist) {
                                        meta.push_str(
                                            &t.tracks_count
                                                .replace("{count}", &count.to_string()),
                                        );
                                        meta.push_str(" · ");
                                    }
                                    meta.push_str(playlist_source_label(playlist, &t));
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(title_w, 14.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            ui.set_clip_rect(
                                                ui.max_rect().intersect(ui.clip_rect()),
                                            );
                                            Frame::none()
                                                .fill(theme.active())
                                                .rounding(Rounding::same(
                                                    theme.radius_sm(),
                                                ))
                                                .inner_margin(Margin::symmetric(
                                                    4.0, 1.0,
                                                ))
                                                .show(ui, |ui| {
                                                    ui.add(
                                                        Label::new(
                                                            RichText::new(
                                                                t.playlist_badge,
                                                            )
                                                            .size(9.5)
                                                            .strong()
                                                            .color(theme.text_muted),
                                                        )
                                                        .selectable(false)
                                                        .truncate(),
                                                    );
                                                });
                                            let remaining = ui.available_width().max(0.0);
                                            if remaining > 0.5 {
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(remaining, 14.0),
                                                    Layout::left_to_right(
                                                        Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.set_width(remaining);
                                                        ui.set_clip_rect(
                                                            ui.max_rect()
                                                                .intersect(
                                                                    ui.clip_rect(),
                                                                ),
                                                        );
                                                        ui.add(
                                                            Label::new(
                                                                RichText::new(meta)
                                                                    .size(11.5)
                                                                    .color(
                                                                        theme.text_muted,
                                                                    ),
                                                            )
                                                            .selectable(false)
                                                            .truncate(),
                                                        );
                                                    },
                                                );
                                            }
                                        },
                                    );
                                },
                            );
                        } else {
                            ui.allocate_space(egui::vec2(0.0, text_h));
                        }

                        ui.add_sized(
                            [duration_col_w, 24.0],
                            Label::new(
                                RichText::new("›")
                                    .size(15.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                        ui.allocate_ui_with_layout(
                            egui::vec2(menu_col_w, 24.0),
                            Layout::right_to_left(Align::Center),
                            |_ui| {},
                        );
                    },
                );
            });
    });
    ui.advance_cursor_after_rect(row_rect);
    response.clicked() || response.double_clicked()
}

fn render_soundcloud_rows(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    render_track_list_rows(
        ui,
        theme,
        language,
        cover_loader,
        tracks,
        current_source,
        is_playing,
    )
}

/// Шапка горизонтальной полки Home: заголовок и стрелки прокрутки.
fn home_shelf_header(ui: &mut egui::Ui, theme: &Theme, title: &str) -> f32 {
    let mut scroll_delta = 0.0_f32;
    let step = (HOME_SHELF_CARD_W + 8.0) * 2.0;
    ui.horizontal(|ui| {
        ui.add(
            Label::new(
                RichText::new(title)
                    .size(15.0)
                    .strong()
                    .color(theme.text_primary),
            )
            .selectable(false),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let arrow_rounding = Rounding::same(theme.radius_sm());
            let right_button = Button::new(
                RichText::new(">")
                    .size(12.0)
                    .color(theme.text_muted),
            )
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border()))
            .rounding(arrow_rounding);
            if ui
                .add_sized([24.0, 22.0], right_button)
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                scroll_delta = -step;
            }
            let left_button = Button::new(
                RichText::new("<")
                    .size(12.0)
                    .color(theme.text_muted),
            )
            .fill(theme.surface)
            .stroke(Stroke::new(1.0_f32, theme.border()))
            .rounding(arrow_rounding);
            if ui
                .add_sized([24.0, 22.0], left_button)
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                scroll_delta = step;
            }
        });
    });
    ui.add_space(4.0);
    scroll_delta
}

/// Горизонтальная полка Home: заголовок, стрелки прокрутки и карточки.
#[allow(clippy::too_many_arguments)]
fn render_home_shelf(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    shelf_id: &str,
    title: &str,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
) -> RowActions {
    let mut actions = RowActions::default();
    let scroll_delta = home_shelf_header(ui, theme, title);

    let len = tracks.len();
    ScrollArea::horizontal()
        .id_salt(("home_shelf_scroll", shelf_id))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if scroll_delta != 0.0 {
                ui.scroll_with_delta(egui::vec2(scroll_delta, 0.0));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for index in 0..len {
                    let Some(track) = tracks.get(index) else {
                        continue;
                    };
                    let selected =
                        current_source.is_some_and(|source| source == &track.source);
                    let cached = cache::is_track_cached(cover_loader.cache_dir, track);
                    let cover = cover_loader.cover_for(track);
                    let card_actions = draw_home_shelf_card(
                        ui,
                        theme,
                        language,
                        shelf_id,
                        track,
                        index,
                        len,
                        selected,
                        cached,
                        cover.as_ref(),
                    );
                    merge_row_actions(&mut actions, card_actions);
                }
            });
        });
    actions
}

/// Квадратная карточка полки Home: клик запускает трек, действия — в `...` / ПКМ.
#[allow(clippy::too_many_arguments)]
fn draw_home_shelf_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    shelf_id: &str,
    track: &Track,
    index: usize,
    len: usize,
    selected: bool,
    cached: bool,
    cover: Option<&TextureHandle>,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();
    let card_id = ui.id().with(("home_shelf_card", shelf_id, index));
    let card_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(HOME_SHELF_CARD_W, HOME_SHELF_CARD_H),
    );
    let response = ui
        .interact(card_rect, card_id.with("click"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = response.hovered();
    let fill = if selected {
        theme.active()
    } else if hovered {
        theme.hover()
    } else {
        theme.surface
    };
    let border = Stroke::new(
        1.0_f32,
        if selected { theme.accent } else { theme.border() },
    );
    let flags = TrackRowFlags {
        show_cover: true,
        allow_drag: false,
        show_cache_action: false,
        show_reorder_buttons: false,
        show_source_badge: false,
    };
    let mut menu_action_taken = false;
    let mut menu_button_clicked = false;

    ui.scope_builder(egui::UiBuilder::new().max_rect(card_rect), |ui| {
        Frame::none()
            .fill(fill)
            .stroke(border)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::same(8.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(HOME_SHELF_CARD_W - 16.0, HOME_SHELF_CARD_H - 16.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(HOME_SHELF_CARD_W - 16.0);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 5.0);
                        let (cover_rect, _) = ui.allocate_exact_size(
                            egui::vec2(HOME_SHELF_COVER, HOME_SHELF_COVER),
                            Sense::hover(),
                        );
                        paint_sharp_cover_rect(
                            ui,
                            cover_rect,
                            cover,
                            theme,
                            &artist_initials(&track.artist),
                            28.0,
                        );
                        ui.add_space(1.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let menu_width = 18.0_f32;
                            let text_width =
                                (ui.available_width() - menu_width - 2.0).max(20.0);
                            let text_height =
                                stacked_text_height(ui, 13.0, 11.0, 1.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(text_width, text_height),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.set_width(text_width);
                                    ui.set_clip_rect(
                                        ui.max_rect().intersect(ui.clip_rect()),
                                    );
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.add(
                                        Label::new(
                                            RichText::new(&track.title)
                                                .size(13.0)
                                                .color(theme.text_primary),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                    let source_short = match &track.source {
                                        TrackSource::Local(_) => "LOCAL",
                                        TrackSource::SoundCloud { .. } => "SC",
                                        TrackSource::YouTube(_) => "YT",
                                    };
                                    let artist_text = format!(
                                        "{} · {}",
                                        track.artist, source_short
                                    );
                                    ui.add(
                                        Label::new(
                                            RichText::new(artist_text)
                                                .size(11.0)
                                                .color(theme.text_muted),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(menu_width, 24.0),
                                Layout::right_to_left(Align::Center),
                                |ui| {
                                    ui.spacing_mut().button_padding =
                                        egui::vec2(2.0, 1.0);
                                    let menu_response = ui.menu_button(
                                        RichText::new("...")
                                            .size(12.0)
                                            .color(theme.text_muted),
                                        |ui| {
                                            if track_row_menu_ui(
                                                ui,
                                                theme,
                                                t,
                                                track,
                                                index,
                                                len,
                                                cached,
                                                flags,
                                                &mut actions,
                                            ) {
                                                menu_action_taken = true;
                                            }
                                        },
                                    );
                                    if menu_response.response.clicked() {
                                        menu_button_clicked = true;
                                    }
                                },
                            );
                        });
                    },
                );
            });
    });
    ui.advance_cursor_after_rect(card_rect);

    response.context_menu(|ui| {
        if track_row_menu_ui(
            ui,
            theme,
            t,
            track,
            index,
            len,
            cached,
            flags,
            &mut actions,
        ) {
            menu_action_taken = true;
        }
    });

    if !menu_action_taken && !menu_button_clicked && response.clicked() {
        actions.play = Some(index);
    }
    actions
}

fn push_community_seed_artist(
    artists: &mut Vec<String>,
    seen: &mut HashSet<String>,
    name: &str,
) {
    if artists.len() >= 5 {
        return;
    }
    const PLACEHOLDER_ARTISTS: [&str; 4] = [
        "youtube",
        "soundcloud",
        "unknown artist",
        "неизвестный исполнитель",
    ];
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = normalize_artist_token(trimmed);
    if key.is_empty() || PLACEHOLDER_ARTISTS.contains(&key.as_str()) {
        return;
    }
    if seen.insert(key) {
        artists.push(trimmed.to_owned());
    }
}

fn community_playlist_key(playlist: &CommunityPlaylist) -> String {
    let source = match playlist.source {
        PlaylistSource::YouTube => "yt",
        PlaylistSource::SoundCloud => "sc",
    };
    format!("{source}:{}", playlist.id)
}

fn external_playlist_marker(playlist: &CommunityPlaylist) -> String {
    let source = match playlist.source {
        PlaylistSource::YouTube => "yt",
        PlaylistSource::SoundCloud => "sc",
    };
    let id = playlist.id.trim();
    let key = if id.is_empty() {
        playlist.url.trim()
    } else {
        id
    };
    format!("external:{source}:{key}")
}

fn dedupe_and_shuffle_community_playlists(
    playlists: Vec<CommunityPlaylist>,
) -> Vec<CommunityPlaylist> {
    let mut result = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_urls = HashSet::new();
    for playlist in playlists {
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
        result.push(playlist);
    }
    if result.len() > 1 {
        let mut state = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            ^ 0x9E37_79B9_7F4A_7C15;
        for i in (1..result.len()).rev() {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let j = (state as usize) % (i + 1);
            result.swap(i, j);
        }
    }
    result
}

fn community_cover_track(playlist: &CommunityPlaylist, index: usize, url: &str) -> Track {
    let id = format!("pl_{}_{index}", playlist.id);
    let source = match playlist.source {
        PlaylistSource::YouTube => TrackSource::YouTube(id),
        PlaylistSource::SoundCloud => TrackSource::SoundCloud {
            id,
            url: String::new(),
        },
    };
    Track {
        title: playlist.title.clone(),
        artist: playlist.author.clone(),
        album: String::new(),
        duration_secs: 0,
        source,
        cover_art: None,
        cover_url: Some(url.to_owned()),
    }
}

fn community_cover_textures(
    playlist: &CommunityPlaylist,
    cover_loader: &mut PlaylistCoverLoader<'_>,
) -> Vec<Option<TextureHandle>> {
    playlist
        .cover_urls
        .iter()
        .take(4)
        .enumerate()
        .map(|(index, url)| {
            if url.trim().is_empty() {
                return None;
            }
            let track = community_cover_track(playlist, index, url);
            cover_loader.cover_for(&track)
        })
        .collect()
}

/// Рисует обложку-коллаж 2×2 из готовых GPU-текстур без склейки на CPU.
fn paint_community_collage(
    ui: &egui::Ui,
    rect: egui::Rect,
    textures: &[Option<TextureHandle>],
    theme: &Theme,
    placeholder: &str,
) {
    let radius = theme.radius_sm();
    let outer_rounding = Rounding::same(radius);
    if textures.len() >= 4 {
        let half_w = rect.width() * 0.5;
        let half_h = rect.height() * 0.5;
        let cells = [
            (
                egui::Rect::from_min_size(rect.min, egui::vec2(half_w, half_h)),
                Rounding {
                    nw: radius,
                    ne: 0.0,
                    sw: 0.0,
                    se: 0.0,
                },
            ),
            (
                egui::Rect::from_min_size(
                    egui::pos2(rect.left() + half_w, rect.top()),
                    egui::vec2(rect.width() - half_w, half_h),
                ),
                Rounding {
                    nw: 0.0,
                    ne: radius,
                    sw: 0.0,
                    se: 0.0,
                },
            ),
            (
                egui::Rect::from_min_size(
                    egui::pos2(rect.left(), rect.top() + half_h),
                    egui::vec2(half_w, rect.height() - half_h),
                ),
                Rounding {
                    nw: 0.0,
                    ne: 0.0,
                    sw: radius,
                    se: 0.0,
                },
            ),
            (
                egui::Rect::from_min_size(
                    egui::pos2(rect.left() + half_w, rect.top() + half_h),
                    egui::vec2(rect.width() - half_w, rect.height() - half_h),
                ),
                Rounding {
                    nw: 0.0,
                    ne: 0.0,
                    sw: 0.0,
                    se: radius,
                },
            ),
        ];
        for (index, (cell_rect, cell_rounding)) in cells.into_iter().enumerate() {
            if let Some(texture) = textures.get(index).and_then(|item| item.as_ref()) {
                egui::Image::new(egui::load::SizedTexture::new(
                    texture.id(),
                    cell_rect.size(),
                ))
                .fit_to_exact_size(cell_rect.size())
                .rounding(cell_rounding)
                .paint_at(ui, cell_rect);
            } else {
                ui.painter()
                    .rect_filled(cell_rect, cell_rounding, theme.active());
            }
        }
        ui.painter()
            .rect_stroke(rect, outer_rounding, Stroke::new(1.0_f32, theme.border()));
        return;
    }

    if let Some(texture) = textures.iter().filter_map(|item| item.as_ref()).next() {
        egui::Image::new(egui::load::SizedTexture::new(texture.id(), rect.size()))
            .fit_to_exact_size(rect.size())
            .rounding(outer_rounding)
            .paint_at(ui, rect);
        ui.painter()
            .rect_stroke(rect, outer_rounding, Stroke::new(1.0_f32, theme.border()));
    } else {
        ui.painter().rect_filled(rect, outer_rounding, theme.active());
        ui.painter()
            .rect_stroke(rect, outer_rounding, Stroke::new(1.0_f32, theme.border()));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            placeholder,
            FontId::proportional(28.0),
            theme.text_muted,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_community_playlist_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    playlist: &CommunityPlaylist,
    covers: &[Option<TextureHandle>],
) -> bool {
    let t = i18n::tr(language);
    let card_id = ui.id().with((
        "community_playlist_card",
        playlist.source,
        playlist.id.as_str(),
    ));
    let card_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(HOME_SHELF_CARD_W, HOME_SHELF_CARD_H),
    );
    let response = ui
        .interact(card_rect, card_id.with("click"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = response.hovered();
    let fill = if hovered {
        theme.hover()
    } else {
        theme.surface
    };
    let border = Stroke::new(1.0_f32, theme.border());
    ui.scope_builder(egui::UiBuilder::new().max_rect(card_rect), |ui| {
        Frame::none()
            .fill(fill)
            .stroke(border)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::same(8.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(HOME_SHELF_CARD_W - 16.0, HOME_SHELF_CARD_H - 16.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(HOME_SHELF_CARD_W - 16.0);
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 5.0);
                        let (cover_rect, _) = ui.allocate_exact_size(
                            egui::vec2(HOME_SHELF_COVER, HOME_SHELF_COVER),
                            Sense::hover(),
                        );
                        paint_community_collage(
                            ui,
                            cover_rect,
                            covers,
                            theme,
                            &artist_initials(&playlist.title),
                        );
                        ui.add_space(1.0);
                        ui.add(
                            Label::new(
                                RichText::new(&playlist.title)
                                    .size(13.0)
                                    .color(theme.text_primary),
                            )
                            .selectable(false)
                            .truncate(),
                        );
                        let source_label = match playlist.source {
                            PlaylistSource::YouTube => t.tab_youtube,
                            PlaylistSource::SoundCloud => t.tab_soundcloud,
                        };
                        let author = playlist.author.trim();
                        let mut meta = if author.is_empty() {
                            source_label.to_owned()
                        } else {
                            format!("{author} · {source_label}")
                        };
                        if let Some(count) = playlist.track_count {
                            meta.push_str(&format!(
                                " · {}",
                                t.tracks_count.replace("{count}", &count.to_string())
                            ));
                        }
                        ui.add(
                            Label::new(
                                RichText::new(meta)
                                    .size(11.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false)
                            .truncate(),
                        );
                    },
                );
            });
    });
    ui.advance_cursor_after_rect(card_rect);

    response.context_menu(|ui| {
        if menu_item(ui, theme, t.copy_url) {
            if !playlist.url.trim().is_empty() {
                ui.ctx().copy_text(playlist.url.clone());
            }
            ui.close_menu();
        }
    });
    response.clicked()
}

#[allow(clippy::too_many_arguments)]
fn render_community_shelf(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    title: &str,
    playlists: &[CommunityPlaylist],
    loading: bool,
    loaded: bool,
    error: Option<&str>,
) -> (bool, Option<CommunityPlaylist>) {
    let t = i18n::tr(language);
    let mut retry = false;
    let mut open = None;
    let scroll_delta = home_shelf_header(ui, theme, title);

    if playlists.is_empty() {
        if loading || !loaded {
            ui.add(
                Label::new(
                    RichText::new(t.loading_online_tracks)
                        .size(13.0)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        } else if let Some(message) = error {
            ui.horizontal(|ui| {
                ui.add(
                    Label::new(
                        RichText::new(short_error_message(message))
                            .size(13.0)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
                let retry_button = Button::new(
                    RichText::new(t.retry)
                        .size(12.5)
                        .color(theme.accent),
                )
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_sm()));
                if ui.add(retry_button).clicked() {
                    retry = true;
                }
            });
        } else {
            ui.add(
                Label::new(
                    RichText::new(t.no_community_playlists)
                        .size(13.0)
                        .color(theme.text_muted),
                )
                .selectable(false),
            );
        }
        return (retry, open);
    }

    ScrollArea::horizontal()
        .id_salt("home_community_playlists_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if scroll_delta != 0.0 {
                ui.scroll_with_delta(egui::vec2(scroll_delta, 0.0));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for playlist in playlists {
                    let covers = community_cover_textures(playlist, cover_loader);
                    if draw_community_playlist_card(
                        ui,
                        theme,
                        language,
                        playlist,
                        &covers,
                    ) {
                        open = Some(playlist.clone());
                    }
                }
            });
        });
    (retry, open)
}

/// Загрузчик компактных обложек для видимых строк плейлиста (через общий
/// фоновый воркер и ограниченный кэш текстур).
struct PlaylistCoverLoader<'a> {
    cache_dir: &'a Path,
    art_cache: &'a HashMap<String, Option<TextureHandle>>,
    art_pending: &'a mut HashSet<String>,
    art_req_tx: &'a Sender<(String, PathBuf, Track, u32)>,
    art_requests_this_frame: &'a mut usize,
}

impl PlaylistCoverLoader<'_> {
    fn cover_for(&mut self, track: &Track) -> Option<TextureHandle> {
        let size = covers::COVER_THUMB_SIZE;
        let key = art_key_for(track, size);
        if let Some(texture) = self.art_cache.get(&key) {
            return texture.clone();
        }
        if self.art_pending.contains(&key) {
            return None;
        }
        if *self.art_requests_this_frame >= MAX_ART_REQUESTS_PER_FRAME {
            return None;
        }
        *self.art_requests_this_frame += 1;
        self.art_pending.insert(key.clone());
        let _ = self.art_req_tx.send((
            key,
            self.cache_dir.to_path_buf(),
            track.clone(),
            size,
        ));
        None
    }
}

/// Маленькая квадратная обложка строки с острыми углами.
fn paint_sharp_cover_rect(
    ui: &egui::Ui,
    rect: egui::Rect,
    texture: Option<&TextureHandle>,
    theme: &Theme,
    placeholder: &str,
    icon_size: f32,
) {
    let rounding = Rounding::same(theme.radius_sm());
    if let Some(texture) = texture {
        egui::Image::new(egui::load::SizedTexture::new(texture.id(), rect.size()))
            .fit_to_exact_size(rect.size())
            .rounding(rounding)
            .paint_at(ui, rect);
    } else {
        ui.painter()
            .rect_filled(rect, rounding, theme.active());
        ui.painter()
            .rect_stroke(rect, rounding, theme.border_stroke());
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            placeholder,
            FontId::proportional(icon_size),
            theme.text_muted,
        );
    }
}

fn paint_cover_rect(
    ui: &egui::Ui,
    rect: egui::Rect,
    texture: Option<&TextureHandle>,
    theme: &Theme,
    placeholder: &str,
    icon_size: f32,
) {
    paint_cover_rect_rounding(
        ui,
        rect,
        texture,
        theme,
        placeholder,
        icon_size,
        Rounding::same(theme.radius_md()),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_cover_rect_rounding(
    ui: &egui::Ui,
    rect: egui::Rect,
    texture: Option<&TextureHandle>,
    theme: &Theme,
    placeholder: &str,
    icon_size: f32,
    rounding: Rounding,
) {
    if let Some(texture) = texture {
        egui::Image::new(egui::load::SizedTexture::new(texture.id(), rect.size()))
            .fit_to_exact_size(rect.size())
            .rounding(rounding)
            .paint_at(ui, rect);
    } else {
        ui.painter().rect_filled(rect, rounding, theme.active());
        ui.painter()
            .rect_stroke(rect, rounding, theme.border_stroke());
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            placeholder,
            FontId::proportional(icon_size),
            theme.text_muted,
        );
    }
}

fn shuffle_tracks(tracks: &mut [Track]) {
    if tracks.len() <= 1 {
        return;
    }
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        ^ 0x9E37_79B9_7F4A_7C15;
    for i in (1..tracks.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = (state as usize) % (i + 1);
        tracks.swap(i, j);
    }
}

fn render_playlist_detail_rows(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
    cover_loader: &mut PlaylistCoverLoader<'_>,
    visible_range: std::ops::Range<usize>,
) -> RowActions {
    let flags = TrackRowFlags {
        show_cover: true,
        allow_drag: true,
        show_cache_action: true,
        show_reorder_buttons: true,
        show_source_badge: false,
    };
    render_track_rows_with_flags(
        ui,
        theme,
        language,
        cover_loader,
        tracks,
        current_source,
        is_playing,
        flags,
        visible_range,
    )
}

fn pick_next_index(
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    shuffle: bool,
) -> Option<usize> {
    if tracks.is_empty() {
        return None;
    }
    if shuffle {
        if tracks.len() == 1 {
            return Some(0);
        }
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        let current_index = current_source
            .and_then(|source| tracks.iter().position(|track| &track.source == source));
        let mut next = (seed as usize) % tracks.len();
        if Some(next) == current_index {
            next = (next + 1) % tracks.len();
        }
        return Some(next);
    }

    match current_source.and_then(|source| {
        tracks
            .iter()
            .position(|track| &track.source == source)
    }) {
        Some(index) if index + 1 < tracks.len() => Some(index + 1),
        Some(_) => None,
        None => Some(0),
    }
}

/// Состояние решения вотчера об автопереходе.
struct WatchDecision {
    generation: u64,
    finished_seq: u64,
    playlist: Vec<Track>,
    index: usize,
    track: Track,
    cookies_browser: Option<String>,
    cookies_file: Option<PathBuf>,
    player_client_fallback: bool,
    youtube_cache_dir: PathBuf,
    soundcloud_cache_root: PathBuf,
    max_cache_bytes: u64,
}

/// Запускает фоновый вотчер окончания трека. Он опрашивает `AudioStatus`
/// каждые 100 мс и сам запускает следующий трек через аудио-движок, поэтому
/// автопереход работает даже при скрытом окне, когда `update()` не вызывается.
fn spawn_playback_watcher(
    shared: Arc<Mutex<PlaybackShared>>,
    status: Arc<AudioStatus>,
    commands: Sender<AudioCommand>,
    bg_tx: Sender<AutoAdvanceEvent>,
    ctx: egui::Context,
) {
    let _ = std::thread::Builder::new()
        .name("nmb-watcher".to_owned())
        .spawn(move || {
            let mut last_finished = status.natural_finish_count();
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let count = status.natural_finish_count();
                if count == last_finished {
                    continue;
                }
                last_finished = count;
                let finished_seq = status.natural_finish_seq();
                // Если после окончания трека уже обработана команда
                // пользователя (Prev/Next/Stop/Pause) — не переключаем.
                if status.playback_seq() != finished_seq {
                    continue;
                }
                ctx.request_repaint();
                handle_natural_finish(
                    &shared,
                    &status,
                    &commands,
                    &bg_tx,
                    &ctx,
                    finished_seq,
                );
            }
        });
}

/// Вычисляет и запускает следующий трек после естественного окончания.
fn handle_natural_finish(
    shared: &Arc<Mutex<PlaybackShared>>,
    status: &Arc<AudioStatus>,
    commands: &Sender<AudioCommand>,
    bg_tx: &Sender<AutoAdvanceEvent>,
    ctx: &egui::Context,
    finished_seq: u64,
) {
    let decision = {
        let Ok(guard) = shared.lock() else {
            return;
        };
        let current_source = guard
            .current_index
            .and_then(|index| guard.playlist.get(index))
            .map(|track| track.source.clone());
        let mut next: Option<(Vec<Track>, usize)> = None;
        if guard.repeat_one {
            if let Some(index) = guard.current_index {
                if index < guard.playlist.len() {
                    next = Some((guard.playlist.clone(), index));
                }
            }
        }
        if next.is_none() {
            if let Some(index) =
                pick_next_index(&guard.queue, current_source.as_ref(), guard.shuffle)
            {
                next = Some((guard.queue.clone(), index));
            } else if let Some(index) =
                pick_next_index(&guard.fallback_tracks, current_source.as_ref(), guard.shuffle)
            {
                next = Some((guard.fallback_tracks.clone(), index));
            }
        }
        let Some((playlist, index)) = next else {
            return;
        };
        let Some(track) = playlist.get(index).cloned() else {
            return;
        };
        WatchDecision {
            generation: guard.user_seq,
            finished_seq,
            playlist,
            index,
            track,
            cookies_browser: guard.cookies_browser.clone(),
            cookies_file: guard.cookies_file.clone(),
            player_client_fallback: guard.player_client_fallback,
            youtube_cache_dir: guard.youtube_cache_dir.clone(),
            soundcloud_cache_root: guard.soundcloud_cache_root.clone(),
            max_cache_bytes: guard.max_cache_bytes,
        }
    };
    let generation = decision.generation;
    let finished_seq = decision.finished_seq;
    let track_title = decision.track.title.clone();
    match decision.track.source.clone() {
        TrackSource::Local(path) => {
            let Ok(mut guard) = shared.lock() else {
                return;
            };
            if guard.user_seq != generation || status.playback_seq() != finished_seq {
                return;
            }
            guard.playlist = decision.playlist.clone();
            guard.current_index = Some(decision.index);
            guard.awaiting_app_apply = true;
            if commands.send(AudioCommand::Play(path.clone())).is_err() {
                guard.awaiting_app_apply = false;
                return;
            }
            let _ = bg_tx.send(AutoAdvanceEvent::Started {
                generation,
                playlist: decision.playlist,
                index: decision.index,
                audio_path: path,
            });
            drop(guard);
            ctx.request_repaint();
        }
        TrackSource::YouTube(video_id) => {
            let cookies = youtube::YtDlpCookies {
                cookies_browser: decision.cookies_browser,
                cookies_file: decision.cookies_file,
                player_client_fallback: decision.player_client_fallback,
            };
            let cache_dir = decision.youtube_cache_dir;
            let max_bytes = decision.max_cache_bytes;
            let shared = Arc::clone(shared);
            let status = Arc::clone(status);
            let commands = commands.clone();
            let bg_tx = bg_tx.clone();
            let ctx = ctx.clone();
            let playlist = decision.playlist;
            let index = decision.index;
            std::thread::spawn(move || {
                let result = youtube::download_to_cache_with_progress(
                    &video_id,
                    &cache_dir,
                    &cookies,
                    &track_title,
                    || ctx.request_repaint(),
                );
                if result.is_ok() {
                    let _ = youtube::enforce_cache_limit(&cache_dir, max_bytes);
                }
                match result {
                    Ok(path) => {
                        let Ok(mut guard) = shared.lock() else {
                            return;
                        };
                        if guard.user_seq != generation || status.playback_seq() != finished_seq
                        {
                            return;
                        }
                        guard.playlist = playlist.clone();
                        guard.current_index = Some(index);
                        guard.awaiting_app_apply = true;
                        if commands.send(AudioCommand::Play(path.clone())).is_err() {
                            guard.awaiting_app_apply = false;
                            return;
                        }
                        let _ = bg_tx.send(AutoAdvanceEvent::Started {
                            generation,
                            playlist,
                            index,
                            audio_path: path,
                        });
                        drop(guard);
                        ctx.request_repaint();
                    }
                    Err(message) => {
                        let valid = shared
                            .lock()
                            .map(|guard| guard.user_seq == generation)
                            .unwrap_or(false);
                        if valid {
                            let _ =
                                bg_tx.send(AutoAdvanceEvent::Error { generation, message });
                            ctx.request_repaint();
                        }
                    }
                }
            });
        }
        TrackSource::SoundCloud { id, url } => {
            let cache_root = decision.soundcloud_cache_root;
            let shared = Arc::clone(shared);
            let status = Arc::clone(status);
            let commands = commands.clone();
            let bg_tx = bg_tx.clone();
            let ctx = ctx.clone();
            let playlist = decision.playlist;
            let index = decision.index;
            std::thread::spawn(move || {
                let result = soundcloud::download_to_cache_with_progress(
                    &id,
                    &url,
                    &cache_root,
                    &track_title,
                    || ctx.request_repaint(),
                );
                match result {
                    Ok(path) => {
                        let Ok(mut guard) = shared.lock() else {
                            return;
                        };
                        if guard.user_seq != generation || status.playback_seq() != finished_seq
                        {
                            return;
                        }
                        guard.playlist = playlist.clone();
                        guard.current_index = Some(index);
                        guard.awaiting_app_apply = true;
                        if commands.send(AudioCommand::Play(path.clone())).is_err() {
                            guard.awaiting_app_apply = false;
                            return;
                        }
                        let _ = bg_tx.send(AutoAdvanceEvent::Started {
                            generation,
                            playlist,
                            index,
                            audio_path: path,
                        });
                        drop(guard);
                        ctx.request_repaint();
                    }
                    Err(message) => {
                        let valid = shared
                            .lock()
                            .map(|guard| guard.user_seq == generation)
                            .unwrap_or(false);
                        if valid {
                            let _ =
                                bg_tx.send(AutoAdvanceEvent::Error { generation, message });
                            ctx.request_repaint();
                        }
                    }
                }
            });
        }
    }
}

impl eframe::App for MusicApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.art_requests_this_frame = 0;
        ctx.set_zoom_factor(self.config.ui_scale.clamp(0.8, 1.5));
        apply_ui_animations(ctx, self.config.animations, self.config.animation_speed);
        self.ensure_active_tab_visible();
        let media_keys_were_enabled = self.media_keys.is_enabled();
        self.media_keys
            .sync_enabled(self.config.media_keys_enabled, ctx);
        if self.media_keys.is_enabled() && !media_keys_were_enabled {
            self.media_metadata_dirty = true;
        }
        self.drain_media_commands();
        self.drain_audio_events();
        self.sync_position_from_audio_status();
        self.drain_auto_advance_events(ctx);
        self.drain_local_scan();
        self.drain_yt_events();
        self.drain_yt_cache();
        let cache_progress_active = self.drain_cache_progress(ctx);
        self.drain_sc_events();
        self.drain_home_events(ctx);
        self.drain_community_playlists(ctx);
        self.drain_community_playlist_tracks(ctx);
        self.drain_saved_external_playlist_tracks(ctx);
        self.drain_lyrics_events(ctx);
        self.drain_art(ctx);
        self.drain_artist_online(ctx);
        self.tick_online_search_debounce(ctx);
        self.handle_keyboard(ctx);
        let current = self.current_track().cloned();
        self.ensure_cover_loading(current.as_ref());
        self.drain_cover_events(ctx);
        self.tick_spectrum(ctx);

        // Единый источник правды для режимов: Now Playing — полноэкранный
        // оверлей без нижнего бара; иначе обычный UI + (опционально) Artist View.
        if self.now_playing_open {
            self.now_playing_overlay(ctx);
        } else {
            self.bottom_player(ctx);
            if !self.config.sidebar_collapsed {
                self.sidebar(ctx);
            }
            self.right_panel(ctx);
            self.central(ctx);
            self.playlist_add_dialog(ctx);
        }
        self.sync_media_state();
        // Публикуем снимок для фонового вотчера (после применения событий UI).
        self.sync_shared_playback();

        // Пока идёт фоновая работа — обновляем UI чаще.
        if self.is_scanning_local
            || self.is_searching
            || self.is_loading_related
            || self.is_caching
            || cache_progress_active
            || self.sc_searching
            || self.is_sc_caching
            || self.home_searching
            || self.home_search_deadline.is_some()
            || self.is_loading_cover
            || !self.art_pending.is_empty()
            || self.lyrics_loading_key.is_some()
            || !self.artist_online_pending.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // Пока трек играет (не на паузе) — обновляем прогресс/время/обложку.
        if self.player.is_playing {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

/// Сканирует папки локальной библиотеки в фоне (для старта приложения).
fn scan_folders(folders: &[PathBuf], language: Language) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut tracks = Vec::new();
    for folder in folders {
        for entry in WalkDir::new(folder).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let extension = path
                .extension()
                .map(|ext| ext.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !matches!(extension.as_str(), "mp3" | "flac" | "ogg" | "wav") {
                continue;
            }
            if seen.insert(path.to_path_buf()) {
                tracks.push(read_track(path, language));
            }
        }
    }
    tracks
}

/// Уникальный ключ трека для отслеживания запрошенной обложки.
fn track_cover_key(track: &Track) -> String {
    match &track.source {
        TrackSource::Local(path) => format!("local:{}", path.display()),
        TrackSource::YouTube(id) => format!(
            "yt:{id}:{}",
            track.cover_url.as_deref().unwrap_or_default()
        ),
        TrackSource::SoundCloud { id, .. } => format!(
            "sc:{id}:{}",
            track.cover_url.as_deref().unwrap_or_default()
        ),
    }
}

/// Хэширует идентичность трека без аллокаций строк (для подписи снимка).
fn hash_track_identity(track: &Track, hasher: &mut DefaultHasher) {
    match &track.source {
        TrackSource::Local(path) => {
            0_u8.hash(hasher);
            path.hash(hasher);
        }
        TrackSource::YouTube(id) => {
            1_u8.hash(hasher);
            id.hash(hasher);
        }
        TrackSource::SoundCloud { id, url } => {
            2_u8.hash(hasher);
            id.hash(hasher);
            url.hash(hasher);
        }
    }
    track.title.hash(hasher);
    track.artist.hash(hasher);
    track.cover_url.hash(hasher);
}

/// Читает метаданные локального аудиофайла через lofty.
fn read_track(path: &Path, language: Language) -> Track {
    let mut title = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let mut artist = i18n::tr(language).unknown_artist.to_owned();
    let mut album = String::new();
    let mut duration_secs = 0_u32;

    if let Ok(tagged_file) = lofty::read_from_path(path) {
        duration_secs = tagged_file
            .properties()
            .duration()
            .as_secs_f64()
            .round()
            .max(0.0) as u32;

        if let Some(tag) = tagged_file.primary_tag().or_else(|| tagged_file.first_tag()) {
            if let Some(value) = tag.title() {
                let value = value.trim();
                if !value.is_empty() {
                    title = value.to_owned();
                }
            }
            if let Some(value) = tag.artist() {
                let value = value.trim();
                if !value.is_empty() {
                    artist = value.to_owned();
                }
            }
            if let Some(value) = tag.album() {
                let value = value.trim();
                if !value.is_empty() {
                    album = value.to_owned();
                }
            }
        }
    }

    Track {
        title,
        artist,
        album,
        duration_secs,
        source: TrackSource::Local(path.to_path_buf()),
        cover_art: None,
        cover_url: None,
    }
}

/// Форматирует размер в мегабайтах с одним знаком после запятой.
fn format_mb(bytes: u64, unit: &str) -> String {
    format!("{:.1} {unit}", bytes as f64 / (1024.0 * 1024.0))
}

/// Компактные строки активных/недавних загрузок в кэш.
fn cache_progress_rows_ui(
    ui: &mut egui::Ui,
    theme: &Theme,
    items: &[cache::CacheProgress],
) -> Option<String> {
    let mut dismissed = None;
    for progress in items {
        Frame::none()
            .fill(theme.surface)
            .stroke(theme.border_stroke())
            .rounding(Rounding::same(theme.radius_sm()))
            .inner_margin(Margin::symmetric(10.0, 7.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let close_w = 20.0;
                    let title_w = (ui.available_width() - close_w - 4.0).max(40.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(title_w, 18.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(&progress.title)
                                        .size(12.5)
                                        .strong()
                                        .color(theme.text_primary),
                                )
                                .selectable(false)
                                .truncate(),
                            );
                        },
                    );
                    let close = Button::new(
                        RichText::new("×").size(13.0).color(theme.text_muted),
                    )
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add_sized([close_w, 18.0], close).clicked() {
                        dismissed = Some(progress.track_id.clone());
                    }
                });
                ui.add(
                    Label::new(
                        RichText::new(cache::format_cache_progress(progress))
                            .size(11.5)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
                ui.add_space(4.0);
                let width = ui.available_width().max(1.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 4.0), Sense::hover());
                let bar_rounding = Rounding::same((theme.rounding * 0.35).clamp(0.0, 3.0));
                ui.painter().rect_filled(rect, bar_rounding, theme.track());
                let fraction = cache::cache_progress_fraction(progress);
                if fraction > 0.0 {
                    let filled = egui::Rect::from_min_size(
                        rect.min,
                        egui::vec2(rect.width() * fraction, rect.height()),
                    );
                    ui.painter().rect_filled(filled, bar_rounding, theme.accent);
                }
            });
        ui.add_space(6.0);
    }
    dismissed
}

fn paths_same(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn stacked_text_height(ui: &egui::Ui, title_size: f32, artist_size: f32, gap: f32) -> f32 {
    ui.ctx().fonts(|fonts| {
        fonts.row_height(&FontId::proportional(title_size))
            + gap
            + fonts.row_height(&FontId::proportional(artist_size))
    })
}

/// Сравнивает две песни по артисту и названию.
fn same_song(left: &Track, right: &Track) -> bool {
    normalize_artist_token(&left.title) == normalize_artist_token(&right.title)
        && artist_matches(&left.artist, &right.artist)
}

/// Уникальная идентичность трека для дедупликации (имя + артист).
fn track_identity(track: &Track) -> String {
    normalize_artist_token(&track.artist) + ":" + &track.title
}

/// Нормализует имя артиста: нижний регистр и одиночные пробелы.
fn push_unique_seed(seeds: &mut Vec<String>, seen: &mut HashSet<String>, artist: &str) {
    let trimmed = artist.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = normalize_artist_token(trimmed);
    if seen.insert(key) {
        seeds.push(trimmed.to_owned());
    }
}

fn normalize_artist_token(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Проверяет, соответствует ли артист запросу.
fn artist_matches(left: &str, right: &str) -> bool {
    let binding_left = normalize_artist_token(left);
    let left_tokens = binding_left.split_whitespace().collect::<Vec<_>>();
    let binding_right = normalize_artist_token(right);
    let right_tokens = binding_right.split_whitespace().collect::<Vec<_>>();
    left_tokens
        .iter()
        .any(|token| right_tokens.iter().any(|other| *other == *token))
}

/// Ключ обложки для фонового кэша текстур: трек + запрошенный размер.
fn art_key_for(track: &Track, size: u32) -> String {
    format!("{}|{size}", track_cover_key(track))
}

/// Инициалы имени артиста/плейлиста (до двух символов, безопасно для UTF-8).
fn artist_initials(name: &str) -> String {
    let mut out = String::new();
    for word in name.split_whitespace() {
        if let Some(ch) = word.chars().next() {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
            if out.chars().count() >= 2 {
                break;
            }
        }
    }
    if out.is_empty() {
        "?".to_owned()
    } else {
        out
    }
}

/// Длительность в компактном виде (`1h 05m`, `42m`).
fn format_total_duration(total_secs: u64) -> String {
    let total = total_secs as u32;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else {
        format!("{minutes}m")
    }
}

/// Есть ли онлайн-трек уже в локальной библиотеке.
fn track_in_library(track: &Track, local_tracks: &[Track]) -> bool {
    local_tracks.iter().any(|local| {
        matches!(local.source, TrackSource::Local(_))
            && (local.source == track.source || same_song(local, track))
    })
}

/// Объединяет SoundCloud и YouTube, убирая дубли и сортируя по популярности.
fn combined_online_tracks(data: &ArtistOnlineData) -> Vec<ArtistOnlineTrack> {
    let mut all: Vec<ArtistOnlineTrack> = data
        .soundcloud
        .iter()
        .chain(data.youtube.iter())
        .cloned()
        .collect();
    all.sort_by(|left, right| {
        right
            .plays
            .unwrap_or(0)
            .cmp(&left.plays.unwrap_or(0))
    });
    let mut seen = HashSet::new();
    let mut result: Vec<ArtistOnlineTrack> = Vec::new();
    for entry in all {
        if !seen.insert(track_identity(&entry.track)) {
            continue;
        }
        if result
            .iter()
            .any(|existing| same_song(&existing.track, &entry.track))
        {
            continue;
        }
        result.push(entry);
    }
    result
}

fn normalize_search_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// Короткая строка ошибки для секции Home (первая строка, ограниченная длина).
fn short_error_message(message: &str) -> String {
    let line = message.lines().next().unwrap_or("").trim();
    if line.chars().count() > 140 {
        let mut shortened: String = line.chars().take(140).collect();
        shortened.push('…');
        shortened
    } else {
        line.to_owned()
    }
}

fn fuzzy_subsequence(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut chars = haystack.chars();
    needle.chars().all(|wanted| chars.any(|ch| ch == wanted))
}

fn search_field_rank(
    field: &str,
    query: &str,
    exact: i32,
    starts: i32,
    contains: i32,
    fuzzy: i32,
) -> i32 {
    if field.is_empty() || query.is_empty() {
        return 0;
    }
    if field == query {
        exact
    } else if field.starts_with(query) {
        starts
    } else if field.contains(query) {
        contains
    } else if fuzzy_subsequence(field, query) {
        fuzzy
    } else {
        0
    }
}

fn score_local_search_entry(entry: &LocalSearchEntry, query: &str) -> i32 {
    if query.is_empty() {
        return 0;
    }
    let mut score = 0;
    score += search_field_rank(&entry.title_lower, query, 100, 70, 45, 20);
    score += search_field_rank(&entry.artist_lower, query, 90, 60, 35, 15);
    score += search_field_rank(&entry.album_lower, query, 80, 50, 30, 10);
    score += search_field_rank(&entry.path_lower, query, 70, 45, 25, 8);
    if score > 0 {
        return score;
    }
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return 0;
    }
    let fields = [
        entry.title_lower.as_str(),
        entry.artist_lower.as_str(),
        entry.album_lower.as_str(),
        entry.path_lower.as_str(),
    ];
    if tokens.iter().all(|token| {
        fields
            .iter()
            .any(|field| field.contains(token) || fuzzy_subsequence(field, token))
    }) {
        10 + tokens.len() as i32 * 2
    } else {
        0
    }
}

fn score_online_search_track(track: &Track, query: &str) -> i32 {
    let score = rank_track(track, query);
    if score > 0 {
        return score;
    }
    let title = track.title.to_lowercase();
    let artist = track.artist.to_lowercase();
    if fuzzy_subsequence(&title, query) || fuzzy_subsequence(&artist, query) {
        10
    } else {
        // Результат пришёл из поиска источника — оставляем его даже при
        // нестрогом совпадении названия/исполнителя.
        1
    }
}

fn duration_matches_filter(secs: u32, filter: SearchDurationFilter) -> bool {
    match filter {
        SearchDurationFilter::Any => true,
        SearchDurationFilter::Short => secs > 0 && secs < 300,
        SearchDurationFilter::Medium => (300..=1200).contains(&secs),
        SearchDurationFilter::Long => secs > 1200,
    }
}

fn track_is_available_offline(cache_dir: &Path, track: &Track) -> bool {
    matches!(track.source, TrackSource::Local(_)) || cache::is_track_cached(cache_dir, track)
}

/// Зарезервированная зона под будущий спектр-анализатор.
#[allow(clippy::too_many_arguments)]
fn draw_spectrum_bars(
    ui: &mut egui::Ui,
    theme: &Theme,
    t: &i18n::Strings,
    width: f32,
    height: f32,
    bars: &[f32],
    peaks: &[f32],
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width.max(60.0), height.max(24.0)),
        Sense::hover(),
    );
    let _ = response.on_hover_text(t.spectrum_placeholder);
    let rounding = Rounding::same(theme.radius_md());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, rounding, theme.surface);
    if theme.border_width > 0.0 {
        painter.rect_stroke(rect, rounding, theme.border_stroke());
    }

    let inner = rect.shrink2(egui::vec2(4.0, 4.0));
    if inner.width() <= 2.0 || inner.height() <= 2.0 {
        return;
    }
    painter.hline(
        inner.x_range(),
        inner.bottom() - 0.5,
        Stroke::new(1.0_f32, theme.track()),
    );

    let count = bars.len().min(SPECTRUM_BARS).max(1);
    let gap = if inner.width() >= 220.0 { 2.0 } else { 1.0 };
    let bar_w =
        ((inner.width() - gap * (count.saturating_sub(1)) as f32) / count as f32).max(1.0);
    let bar_rounding = Rounding::same(theme.radius_sm());
    for index in 0..count {
        let value = bars.get(index).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        let x = inner.left() + index as f32 * (bar_w + gap);
        let bar_h = inner.height() * value;
        if bar_h > 0.5 {
            let bar_rect = egui::Rect::from_min_max(
                egui::pos2(x, inner.bottom() - bar_h),
                egui::pos2(x + bar_w, inner.bottom()),
            );
            let color = lerp_color(theme.track(), theme.accent, 0.45 + 0.55 * value);
            painter.rect_filled(bar_rect, bar_rounding, color);
        }
        let peak = peaks.get(index).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        if peak > 0.01 {
            let peak_y = (inner.bottom() - inner.height() * peak)
                .clamp(inner.top(), inner.bottom());
            painter.hline(
                x..=(x + bar_w),
                peak_y,
                Stroke::new(1.5_f32, theme.accent_hover),
            );
        }
    }
}

/// Компактный баннер ошибки конкретного онлайн-источника в результатах поиска.
fn search_error_banner(ui: &mut egui::Ui, theme: &Theme, source: &str, message: &str) {
    Frame::none()
        .fill(theme.surface)
        .stroke(theme.border_stroke())
        .rounding(Rounding::ZERO)
        .inner_margin(Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    Label::new(
                        RichText::new(source)
                            .size(11.5)
                            .strong()
                            .color(theme.danger),
                    )
                    .selectable(false),
                );
                ui.add(
                    Label::new(
                        RichText::new(message)
                            .size(12.0)
                            .color(theme.text_muted),
                    )
                    .selectable(false)
                    .truncate(),
                );
            });
        });
    ui.add_space(6.0);
}

fn rank_name(name: &str, query: &str) -> i32 {
    if query.is_empty() {
        return 0;
    }
    let lower = name.to_lowercase();
    if lower == query {
        100
    } else if lower.starts_with(query) {
        70
    } else if lower.contains(query) {
        40
    } else {
        0
    }
}

fn rank_track(track: &Track, query: &str) -> i32 {
    if query.is_empty() {
        return 0;
    }
    let title = track.title.to_lowercase();
    let artist = track.artist.to_lowercase();
    let mut score = 0;
    if title == query {
        score += 100;
    } else if title.starts_with(query) {
        score += 70;
    } else if title.contains(query) {
        score += 45;
    }
    if artist == query {
        score += 90;
    } else if artist.starts_with(query) {
        score += 60;
    } else if artist.contains(query) {
        score += 35;
    }
    score
}

fn settings_section_header(ui: &mut egui::Ui, theme: &Theme, title: &str) {
    ui.add_space(16.0);
    ui.add(
        Label::new(
            RichText::new(title)
                .size(15.0)
                .strong()
                .color(theme.text_primary),
        )
        .selectable(false),
    );
    ui.add_space(2.0);
    ui.separator();
    ui.add_space(8.0);
}

fn settings_row<R>(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    add_control: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.set_max_width(ui.available_width());
    let row_width = ui.available_width().max(1.0);
    let spacing = 10.0_f32;
    let min_control = 150.0_f32;
    let max_label = (row_width - min_control - spacing).max(60.0);
    let label_width = (row_width * 0.48).clamp(80.0, 320.0).min(max_label);
    let control_width = (row_width - label_width - spacing).max(48.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(label_width);
                ui.add(
                    Label::new(
                        RichText::new(label)
                            .size(13.0)
                            .color(theme.text_primary),
                    )
                    .selectable(false)
                    .truncate(),
                );
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(control_width, 24.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.set_width(control_width);
                add_control(ui)
            },
        )
        .inner
    })
    .inner
}

fn settings_combo_row<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    id_salt: &str,
    selected_text: &str,
    value: &mut T,
    add_options: impl FnOnce(&mut egui::Ui, &mut T),
) -> bool {
    let previous = *value;
    settings_row(ui, theme, label, |ui| {
        let width = ui.available_width().clamp(90.0, 200.0);
        egui::ComboBox::from_id_salt(("settings_combo", id_salt))
            .selected_text(
                RichText::new(selected_text)
                    .size(12.5)
                    .color(theme.text_primary),
            )
            .width(width)
            .show_ui(ui, |ui| {
                add_options(ui, value);
            });
    });
    *value != previous
}

fn settings_text_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    hint: &str,
    value: &mut String,
) -> bool {
    settings_row(ui, theme, label, |ui| {
        let width = ui.available_width().clamp(120.0, 320.0);
        ui.add(
            TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(width)
                .text_color(theme.text_primary),
        )
        .changed()
    })
}

fn settings_checkbox_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &mut bool,
) -> bool {
    settings_row(ui, theme, label, |ui| ui.checkbox(value, "").changed())
}

fn settings_slider_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    decimals: usize,
) -> bool {
    settings_row(ui, theme, label, |ui| {
        let inner_width = ui.available_width().max(1.0);
        let gap = ui.spacing().item_spacing.x;
        let value_width = 46.0_f32;
        let slider_width = (inner_width - value_width - gap).clamp(48.0, 220.0);
        ui.allocate_ui_with_layout(
            egui::vec2(value_width, 20.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.set_width(value_width);
                ui.add(
                    Label::new(
                        RichText::new(format!("{:.*}", decimals, *value))
                            .size(12.5)
                            .color(theme.text_primary),
                    )
                    .selectable(false),
                );
            },
        );
        let (response, value_changed) =
            thin_scrubber(ui, theme, value, min, max, slider_width, 20.0);
        value_changed || response.changed()
    })
}

fn track_like_key(track: &Track) -> String {
    match &track.source {
        TrackSource::Local(path) => format!("local:{}", path.display()),
        TrackSource::YouTube(id) => format!("yt:{id}"),
        TrackSource::SoundCloud { id, .. } => format!("sc:{id}"),
    }
}

fn track_source_target(track: &Track) -> String {
    match &track.source {
        TrackSource::Local(path) => path.to_string_lossy().into_owned(),
        TrackSource::YouTube(id) => {
            if id.starts_with("http://") || id.starts_with("https://") {
                id.clone()
            } else {
                format!("https://www.youtube.com/watch?v={id}")
            }
        }
        TrackSource::SoundCloud { id, url } => {
            if !url.trim().is_empty() {
                url.clone()
            } else if id.starts_with("http://") || id.starts_with("https://") {
                id.clone()
            } else {
                format!("https://soundcloud.com/{id}")
            }
        }
    }
}

fn open_track_source(track: &Track) {
    let target = match &track.source {
        TrackSource::Local(path) => path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned()),
        _ => track_source_target(track),
    };
    if target.trim().is_empty() {
        return;
    }
    let _ = std::process::Command::new("xdg-open")
        .arg(target)
        .spawn();
}

fn hover_anim_for_next(ui: &egui::Ui, id: egui::Id, size: egui::Vec2) -> f32 {
    let rect = egui::Rect::from_min_size(ui.cursor().min, size);
    let hovered = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| rect.contains(pos));
    anim_bool(ui.ctx(), id, hovered)
}

/// Текстовое поле с плавной бегущей строкой при переполнении.
/// Скроллится только при ховере или воспроизведении и только если анимации включены.
#[allow(clippy::too_many_arguments)]
fn marquee_text(
    ui: &mut egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    width: f32,
    playing: bool,
    centered: bool,
) -> egui::Response {
    let width = width.max(1.0);
    let font_id = FontId::proportional(size);
    let row_h = ui.fonts(|fonts| fonts.row_height(&font_id));
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, row_h),
        Sense::click(),
    );
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_id, color);
    let text_w = galley.size().x;
    let overflow = text_w > width + 0.5;
    let should_scroll = overflow
        && !animations_off(ui.ctx())
        && (response.hovered() || playing);
    let clip_rect = rect.intersect(ui.clip_rect());
    let painter = ui.painter().with_clip_rect(clip_rect);
    let y = rect.center().y - galley.size().y * 0.5;
    if should_scroll {
        let settings = ui_anim_settings(ui.ctx());
        let speed = 28.0 * settings.speed;
        let gap = 36.0;
        let span = text_w + gap;
        let time = ui.input(|input| input.time) as f32;
        let offset = (time * speed) % span;
        painter.galley(
            egui::pos2(rect.left() - offset, y),
            galley.clone(),
            color,
        );
        painter.galley(
            egui::pos2(rect.left() - offset + span, y),
            galley,
            color,
        );
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    } else {
        let x = if centered && !overflow {
            rect.center().x - text_w * 0.5
        } else {
            rect.left()
        };
        painter.galley(egui::pos2(x, y), galley, color);
    }
    response
}

/// Минималистичный тонкий слайдер без «бублика» и белой обводки.
/// Возвращает ответ и факт изменения значения.
fn thin_scrubber(
    ui: &mut egui::Ui,
    theme: &Theme,
    value: &mut f32,
    min: f32,
    max: f32,
    width: f32,
    height: f32,
) -> (egui::Response, bool) {
    let width = width.max(40.0);
    let height = height.max(12.0);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, height),
        Sense::click_and_drag(),
    );
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let span = (max - min).max(f32::EPSILON);
    let handle_pad = 5.0_f32;
    let track_left = rect.left() + handle_pad;
    let track_width = (rect.width() - handle_pad * 2.0).max(1.0);
    let mut changed = false;
    if response.dragged() || response.drag_started() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = ((pos.x - track_left) / track_width).clamp(0.0, 1.0);
            let new_value = min + t * span;
            if (*value - new_value).abs() > f32::EPSILON {
                *value = new_value;
                changed = true;
            }
        }
    }
    let fraction = ((*value - min) / span).clamp(0.0, 1.0);
    let painter = ui.painter_at(rect);
    let track_h = 3.0;
    let track_rect = egui::Rect::from_min_size(
        egui::pos2(track_left, rect.center().y - track_h * 0.5),
        egui::vec2(track_width, track_h),
    );
    let track_rounding = Rounding::same((theme.rounding * 0.35).clamp(1.0, 4.0));
    painter.rect_filled(track_rect, track_rounding, theme.track());
    let filled_w = track_rect.width() * fraction;
    if filled_w > 0.0 {
        let filled =
            egui::Rect::from_min_size(track_rect.min, egui::vec2(filled_w, track_h));
        painter.rect_filled(filled, track_rounding, theme.accent);
    }
    let handle_center = egui::pos2(
        track_rect.left() + track_rect.width() * fraction,
        rect.center().y,
    );
    let handle_rect = egui::Rect::from_center_size(handle_center, egui::vec2(10.0, 10.0));
    let handle_rounding = Rounding::same((theme.rounding * 0.5).clamp(2.0, 6.0));
    painter.rect_filled(handle_rect, handle_rounding, theme.text_primary);
    let mut response = response;
    if changed {
        response.mark_changed();
    }
    (response, changed)
}

/// Тонкий seek-скраббер с ховер-превью позиции и временем.
fn seek_scrubber(
    ui: &mut egui::Ui,
    theme: &Theme,
    value: &mut f32,
    duration: f32,
    width: f32,
) -> (egui::Response, bool) {
    let width = width.max(60.0);
    let height = 24.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, height),
        Sense::click_and_drag(),
    );
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let span = duration.max(f32::EPSILON);
    let mut changed = false;
    if response.dragged() || response.drag_started() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let fraction = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            let new_value = fraction * span;
            if (*value - new_value).abs() > f32::EPSILON {
                *value = new_value;
                changed = true;
            }
        }
    }
    let fraction = (*value / span).clamp(0.0, 1.0);
    let track_y = rect.bottom() - 5.0;
    let track_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left(), track_y - 1.0),
        egui::pos2(rect.right(), track_y + 2.0),
    );
    let track_rounding = Rounding::same((theme.rounding * 0.35).clamp(0.0, 3.0));
    let painter = ui.painter_at(rect.expand(2.0));
    painter.rect_filled(track_rect, track_rounding, theme.track());
    let filled_w = track_rect.width() * fraction;
    if filled_w > 0.0 {
        let filled = egui::Rect::from_min_size(
            track_rect.min,
            egui::vec2(filled_w, track_rect.height()),
        );
        painter.rect_filled(filled, track_rounding, theme.accent);
    }
    let handle_center = egui::pos2(
        track_rect.left() + track_rect.width() * fraction,
        track_y,
    );
    let handle_rect = egui::Rect::from_center_size(handle_center, egui::vec2(8.0, 8.0));
    painter.rect_filled(
        handle_rect,
        Rounding::same((theme.rounding * 0.5).clamp(0.0, 5.0)),
        theme.text_primary,
    );
    if response.hovered() || response.dragged() {
        if let Some(pos) = ui
            .ctx()
            .pointer_hover_pos()
            .or_else(|| response.interact_pointer_pos())
        {
            let preview_fraction =
                ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
            let preview_x = rect.left() + rect.width() * preview_fraction;
            painter.vline(
                preview_x,
                (track_y - 4.0)..=(track_y + 3.0),
                Stroke::new(1.0_f32, theme.accent),
            );
            let preview_secs = (preview_fraction * duration) as u32;
            painter.text(
                egui::pos2(preview_x, rect.top() + 1.0),
                egui::Align2::CENTER_TOP,
                format_time(preview_secs),
                FontId::proportional(9.5),
                theme.text_primary,
            );
        }
    }
    let mut response = response;
    if changed {
        response.mark_changed();
    }
    (response, changed)
}

/// Вкладка-фильтр (категория поиска / источник на странице артиста).
fn home_source_tab(
    ui: &mut egui::Ui,
    theme: &Theme,
    id_salt: &str,
    label: &str,
    active: bool,
) -> bool {
    let id = ui.id().with(("home_source_tab", id_salt));
    let active_t = anim_bool(ui.ctx(), id.with("active"), active);
    let text_color = lerp_color(theme.text_muted, theme.accent, active_t);
    let fill = lerp_color(Color32::TRANSPARENT, theme.active(), active_t);
    let stroke = Stroke::new(
        1.0_f32,
        lerp_color(theme.border(), theme.accent, active_t * 0.55),
    );
    let button = Button::new(RichText::new(label).size(12.0).strong().color(text_color))
        .fill(fill)
        .stroke(stroke)
        .rounding(Rounding::same(theme.radius_sm()));
    let response = ui
        .add(button)
        .on_hover_cursor(CursorIcon::PointingHand);
    if active_t > 0.01 {
        ui.painter().hline(
            response.rect.x_range(),
            response.rect.bottom() - 0.5,
            Stroke::new(
                1.0_f32,
                lerp_color(Color32::TRANSPARENT, theme.accent, active_t),
            ),
        );
    }
    response.clicked()
}

fn filter_chip(ui: &mut egui::Ui, theme: &Theme, label: &str, active: bool) -> bool {
    let id = ui.id().with(("filter_chip", label));
    let active_t = anim_bool(ui.ctx(), id.with("active"), active);
    let text_color = lerp_color(theme.text_muted, theme.accent, active_t);
    let button = Button::new(RichText::new(label).size(11.5).strong().color(text_color))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(theme.radius_sm()));
    let response = ui.add(button).on_hover_cursor(CursorIcon::PointingHand);
    if active_t > 0.01 {
        ui.painter().hline(
            response.rect.x_range(),
            response.rect.bottom() - 1.0,
            Stroke::new(1.0_f32, lerp_color(Color32::TRANSPARENT, theme.accent, active_t)),
        );
    }
    response.clicked()
}

/// Строки популярных онлайн-треков на странице артиста.
#[allow(clippy::too_many_arguments)]
fn render_online_artist_rows(
    ui: &mut egui::Ui,
    theme: &Theme,
    language: Language,
    tracks: &[ArtistOnlineTrack],
    covers: &[Option<TextureHandle>],
    in_library: &[bool],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();

    for (index, entry) in tracks.iter().enumerate() {
        let track = &entry.track;
        let selected = current_source.is_some_and(|source| source == &track.source);
        let row_fill = if selected {
            theme.active()
        } else {
            Color32::TRANSPARENT
        };
        let mut play_clicked = false;
        let mut artist_clicked = false;
        let mut add_clicked = false;

        Frame::none()
            .fill(row_fill)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::symmetric(14.0, 6.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let cover_size = egui::vec2(40.0, 40.0);
                        let (cover_rect, _) =
                            ui.allocate_exact_size(cover_size, Sense::hover());
                        paint_cover_rect(
                            ui,
                            cover_rect,
                            covers.get(index).and_then(|cover| cover.as_ref()),
                            theme,
                            &artist_initials(&track.artist),
                            16.0,
                        );
                        ui.add_space(8.0);

                        let in_lib = in_library.get(index).copied().unwrap_or(false);
                        let reserve = if in_lib { 340.0 } else { 260.0 };
                        let title_w = (ui.available_width() - reserve).max(80.0);
                        let text_h = stacked_text_height(ui, 14.5, 12.0, 2.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(title_w, text_h),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let title_response = ui.add(
                                    Label::new(
                                        RichText::new(&track.title)
                                            .size(14.5)
                                            .color(theme.text_primary),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                                let title_click = title_response.interact(Sense::click());
                                if title_click.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                if title_click.clicked() {
                                    play_clicked = true;
                                }
                                let artist_response = ui.add(
                                    Label::new(
                                        RichText::new(&track.artist)
                                            .size(12.0)
                                            .color(theme.text_muted),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                                let artist_click =
                                    artist_response.interact(Sense::click());
                                if artist_click.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                if artist_click.clicked() {
                                    artist_clicked = true;
                                }
                            },
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let play_glyph = if selected && is_playing {
                                "⏸"
                            } else {
                                "▶"
                            };
                            let play_button = Button::new(
                                RichText::new(play_glyph)
                                    .size(12.5)
                                    .color(Color32::WHITE),
                            )
                            .fill(theme.accent)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui.add_sized([32.0, 28.0], play_button).clicked() {
                                play_clicked = true;
                            }
                            let add_button = Button::new(
                                RichText::new(t.add_to_playlist_button)
                                    .size(12.0)
                                    .color(theme.text_muted),
                            )
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui.add_sized([98.0, 28.0], add_button).clicked() {
                                add_clicked = true;
                            }
                            if in_lib {
                                ui.add(
                                    Label::new(
                                        RichText::new(t.in_library)
                                            .size(11.5)
                                            .color(theme.accent),
                                    )
                                    .selectable(false),
                                );
                            }
                            ui.add(
                                Label::new(
                                    RichText::new(format_time(track.duration_secs))
                                        .size(12.5)
                                        .color(theme.text_muted),
                                )
                                .selectable(false),
                            );
                        });
                    },
                );
            });

        if artist_clicked {
            actions.artist = Some(track.artist.clone());
        } else if add_clicked {
            actions.add_to_playlist = Some(index);
        } else if play_clicked {
            actions.play = Some(index);
        }
    }

    actions
}
