use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Button, Color32, ColorImage, CursorIcon, FontId, Frame, Label, Layout, Margin,
    RichText, Rounding, ScrollArea, Sense, Slider, Stroke, TextEdit, TextureHandle, TextureOptions,
};
use lofty::prelude::*;
use walkdir::WalkDir;

use crate::audio::{spawn_audio_engine, AudioCommand, AudioEngine, AudioEvent};
use crate::cache;
use crate::config::AppConfig;
use crate::covers;
use crate::i18n::{self, Language};
use crate::models::{format_time, PlayerState, Tab, Track, TrackSource};
use crate::soundcloud;
use crate::storage::{self, Playlist};
use crate::theme::Theme;
use crate::youtube;

/// Список треков, из которого пользователь запустил воспроизведение.
#[derive(Clone, Copy)]
enum TrackList {
    Local,
    Youtube,
    YoutubeRelated,
    SoundCloud,
    Queue,
    Playlist,
    History,
}

/// Действия, выбранные пользователем в строке трека.
#[derive(Default)]
struct RowActions {
    play: Option<usize>,
    queue: Option<usize>,
    add_to_playlist: Option<usize>,
    remove: Option<usize>,
    remove_from_cache: Option<usize>,
}

/// Приложение плеера: хранит тему, состояние плеера и строку поиска.
#[allow(dead_code)]
pub struct MusicApp {
    theme: Theme,
    player: PlayerState,
    /// Поисковый запрос вкладки «Библиотека».
    search_query: String,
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
    /// Пользователь в данный момент перетаскивает ползунок прогресса.
    seeking: bool,
    /// Предыдущий запуск завершился ошибкой — не автопереключаем трек.
    had_audio_error: bool,
    /// Последние настройки/пути приложения.
    config: AppConfig,

    // --- Фоновое сканирование локальных папок при старте ---
    is_scanning_local: bool,
    local_scan_tx: Sender<Vec<Track>>,
    local_scan_rx: Receiver<Vec<Track>>,

    // --- Плейлисты и история ---
    playlists: Vec<Playlist>,
    selected_playlist: Option<String>,
    playlist_name_input: String,
    playlist_add_track: Option<Track>,
    playlist_status: Option<String>,
    history: Vec<Track>,

    // --- Единый кэш: закэшированные размеры и статус операций ---
    cache_sc_bytes: u64,
    cache_yt_bytes: u64,
    cache_covers_bytes: u64,
    cache_action_status: Option<String>,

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
    sc_search_tx: Sender<Result<Vec<Track>, String>>,
    sc_search_rx: Receiver<Result<Vec<Track>, String>>,
    sc_cache_tx: Sender<(u64, usize, Result<PathBuf, String>)>,
    sc_cache_rx: Receiver<(u64, usize, Result<PathBuf, String>)>,
    is_sc_caching: bool,
    sc_cache_status: Option<String>,
    sc_cache_request_id: u64,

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
    yt_search_tx: Sender<Result<Vec<Track>, String>>,
    yt_search_rx: Receiver<Result<Vec<Track>, String>>,
    /// Канал похожих треков: (номер запроса, результат).
    yt_related_tx: Sender<(u64, Result<Vec<Track>, String>)>,
    yt_related_rx: Receiver<(u64, Result<Vec<Track>, String>)>,
    /// Канал получения прямой аудиоссылки: (video_id, результат).
    yt_resolve_tx: Sender<(String, Result<String, String>)>,
    yt_resolve_rx: Receiver<(String, Result<String, String>)>,
    related_request_id: u64,
    pending_resolves: usize,

    // --- Настройки YouTube (cookies / авторизация) ---
    /// Использовать cookies из браузера (None, "firefox", "chrome", "brave", "edge")
    cookies_browser: Option<String>,
    /// Путь к файлу cookies.txt
    cookies_file: Option<PathBuf>,
    /// Fallback-клиент для yt-dlp
    player_client_fallback: bool,
}

impl MusicApp {
    pub fn new(theme: Theme) -> Self {
        let config = storage::load_config();
        let playlists = storage::load_playlists();
        let history = storage::load_history();
        let selected_playlist = playlists.first().map(|playlist| playlist.id.clone());

        let audio = spawn_audio_engine();
        let _ = audio.send(AudioCommand::SetVolume(config.volume));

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
        let (local_scan_tx, local_scan_rx) = mpsc::channel();
        let (cover_tx, cover_rx) = mpsc::channel();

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

        let cookies_browser = config.cookies_browser.clone();
        let cookies_file = config.cookies_file.clone();
        let cache_base = config.cache_dir();
        let cache_sc_bytes = cache::dir_size_bytes(&cache::soundcloud_dir(&cache_base));
        let cache_yt_bytes = cache::dir_size_bytes(&cache::youtube_dir(&cache_base));
        let cache_covers_bytes = cache::dir_size_bytes(&cache::covers_dir(&cache_base));

        Self {
            theme,
            audio,
            player,
            search_query: String::new(),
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
            seeking: false,
            had_audio_error: false,
            config,
            is_scanning_local,
            local_scan_tx,
            local_scan_rx,
            playlists,
            selected_playlist,
            playlist_name_input: String::new(),
            playlist_add_track: None,
            playlist_status: None,
            history,
            cache_sc_bytes,
            cache_yt_bytes,
            cache_covers_bytes,
            cache_action_status: None,
            is_caching: false,
            cache_status: None,
            cache_request_id: 0,
            yt_cache_tx,
            yt_cache_rx,
            sc_input: String::new(),
            sc_results: Vec::new(),
            sc_searching: false,
            sc_status: None,
            sc_search_tx,
            sc_search_rx,
            sc_cache_tx,
            sc_cache_rx,
            is_sc_caching: false,
            sc_cache_status: None,
            sc_cache_request_id: 0,
            yt_input: String::new(),
            yt_results: Vec::new(),
            yt_related: Vec::new(),
            is_searching: false,
            is_loading_related: false,
            yt_status: None,
            yt_selected: None,
            yt_dlp_available: youtube::is_yt_dlp_available(),
            yt_search_tx,
            yt_search_rx,
            yt_related_tx,
            yt_related_rx,
            yt_resolve_tx,
            yt_resolve_rx,
            related_request_id: 0,
            pending_resolves: 0,
            cookies_browser,
            cookies_file,
            player_client_fallback: false,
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
    }

    /// Запускает фоновую загрузку обложки при смене текущего трека.
    fn ensure_cover_loading(&mut self, track: Option<&Track>) {
        let key = track.map(track_cover_key);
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
            let image = covers::load_cover_image(&cache_dir, &track);
            let _ = tx.send((request_id, image));
        });
    }

    fn drain_cover_events(&mut self, ctx: &egui::Context) {
        while let Ok((request_id, image)) = self.cover_rx.try_recv() {
            if request_id != self.cover_request_id {
                continue;
            }
            self.is_loading_cover = false;
            self.current_cover = image.map(|image| {
                ctx.load_texture(
                    format!("cover_{request_id}"),
                    image,
                    TextureOptions::LINEAR,
                )
            });
        }
    }

    fn play_local_file(&mut self, path: PathBuf) {
        self.error = None;
        self.player.position_secs = 0.0;
        self.had_audio_error = false;
        let current = self.current_track().cloned();
        let audio_path = path.clone();
        if self.audio.send(AudioCommand::Play(path)) {
            self.current_audio_path = Some(audio_path);
            self.player.is_playing = true;
            self.started = true;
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
            Ok(true) => {
                self.refresh_cache_stats();
                t.status_track_removed_from_cache.to_owned()
            }
            Ok(false) => {
                self.refresh_cache_stats();
                t.status_track_not_cached.to_owned()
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
                self.refresh_cache_stats();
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

    /// Сохраняет текущие настройки в `config.json`.
    fn persist_config(&mut self) {
        self.config.volume = self.player.volume;
        self.config.shuffle = self.player.shuffle;
        self.config.repeat_one = self.player.repeat_one;
        self.config.cookies_browser = self.cookies_browser.clone();
        self.config.cookies_file = self.cookies_file.clone();
        self.config.theme = self.theme;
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
        if storage::push_history(&mut self.history, track) {
            if let Err(err) = storage::save_history(&self.history) {
                eprintln!("[nmb] не удалось сохранить историю: {err}");
            }
        }
    }

    fn selected_playlist_tracks(&self) -> Vec<Track> {
        let Some(id) = self.selected_playlist.as_deref() else {
            return Vec::new();
        };
        self.playlists
            .iter()
            .find(|playlist| playlist.id == id)
            .map(|playlist| playlist.tracks.clone())
            .unwrap_or_default()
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
        let _ = changed;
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

        self.cache_request_id = self.cache_request_id.wrapping_add(1);
        self.sc_cache_request_id = self.sc_cache_request_id.wrapping_add(1);
        let request_id = self.cache_request_id;
        let sc_request_id = self.sc_cache_request_id;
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
                std::thread::spawn(move || {
                    let result = youtube::download_to_cache(&video_id, &cache_dir, &cookies);
                    if result.is_ok() {
                        let _ = youtube::enforce_cache_limit(&cache_dir, max_bytes);
                    }
                    let _ = tx.send((request_id, index, result));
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
                std::thread::spawn(move || {
                    let result = soundcloud::download_to_cache(&id, &url, &cache_root);
                    let _ = tx.send((sc_request_id, index, result));
                });
            }
        }
    }

    fn stop_audio(&mut self) {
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

    fn toggle_play(&mut self) {
        if self.player.playlist.is_empty() {
            return;
        }
        if self.player.is_playing {
            let _ = self.audio.send(AudioCommand::Pause);
            self.player.is_playing = false;
            self.error = None;
        } else if self.started {
            let _ = self.audio.send(AudioCommand::Resume);
            self.player.is_playing = true;
            self.error = None;
        } else {
            self.play_current();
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
    fn switch_tab(&mut self, tab: Tab) {
        if self.player.active_tab != tab {
            if let Some(active) = self.active_input_tab {
                if active != tab {
                    self.active_input_tab = None;
                }
            }
            self.player.active_tab = tab;
        }
    }

    fn yt_cookies(&self) -> youtube::YtDlpCookies {
        youtube::YtDlpCookies {
            cookies_browser: self.cookies_browser.clone(),
            cookies_file: self.cookies_file.clone(),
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
        if self.is_searching {
            return;
        }
        self.yt_dlp_available = youtube::is_yt_dlp_available();
        if !self.yt_dlp_available {
            self.yt_status = Some(t.status_ytdlp_missing.to_owned());
            return;
        }
        self.is_searching = true;
        self.yt_status = Some(t.status_searching.to_owned());
        let cookies = self.yt_cookies();
        let tx = self.yt_search_tx.clone();
        std::thread::spawn(move || {
            let result = youtube::search_tracks(query, 20, &cookies);
            let _ = tx.send(result);
        });
    }

    fn start_yt_related(&mut self, video_id: String) {
        self.related_request_id += 1;
        let request_id = self.related_request_id;
        self.is_loading_related = true;
        let cookies = self.yt_cookies();
        let tx = self.yt_related_tx.clone();
        std::thread::spawn(move || {
            let result = youtube::fetch_related(&video_id, 20, &cookies);
            let _ = tx.send((request_id, result));
        });
    }

    fn drain_yt_events(&mut self) {
        while let Ok(result) = self.yt_search_rx.try_recv() {
            self.is_searching = false;
            match result {
                Ok(tracks) => {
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
                Ok(tracks) => self.yt_related = tracks,
                Err(_) => self.yt_related.clear(),
            }
        }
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
        if self.sc_searching {
            return;
        }
        if !youtube::is_yt_dlp_available() {
            self.sc_status = Some(t.status_ytdlp_missing.to_owned());
            return;
        }
        self.sc_searching = true;
        self.sc_status = Some(t.status_searching.to_owned());
        let tx = self.sc_search_tx.clone();
        std::thread::spawn(move || {
            let result = soundcloud::search_tracks(query, 20);
            let _ = tx.send(result);
        });
    }

    fn drain_sc_events(&mut self) {
        while let Ok(result) = self.sc_search_rx.try_recv() {
            self.sc_searching = false;
            match result {
                Ok(tracks) => {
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

    /// Автопереход после естественного завершения трека.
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
            Tab::YouTube => Some(self.yt_results.clone()),
            Tab::SoundCloud => Some(self.sc_results.clone()),
            Tab::Queue => None,
            Tab::Playlists => Some(self.selected_playlist_tracks()),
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
            TrackList::Playlist => self.selected_playlist_tracks(),
            TrackList::History => self.history.clone(),
        };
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

    /// Забирает события из аудио-потока (позиция, конец трека, ошибка).
    fn drain_audio_events(&mut self) {
        while let Some(event) = self.audio.poll_event() {
            match event {
                AudioEvent::Position(position) => {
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
                    self.player.is_playing = false;
                    self.started = false;
                    self.current_audio_path = None;
                    if self.had_audio_error {
                        self.had_audio_error = false;
                    } else {
                        self.advance_after_finish();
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

    /// Нижняя панель плеера: обложка, управление и громкость.
    fn bottom_player(&mut self, ctx: &egui::Context) {
        let theme = self.theme;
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
            .exact_height(92.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::none().fill(theme.bg_secondary))
            .show(ctx, |ui| {
                // Тонкая линия-разделитель ровно по верхнему краю панели.
                let panel_rect = ui.max_rect();
                ui.painter().hline(
                    panel_rect.x_range(),
                    panel_rect.top() + 0.5,
                    Stroke::new(1.0_f32, theme.separator()),
                );

                Frame::none()
                    .inner_margin(Margin::symmetric(20.0, 0.0))
                    .show(ui, |ui| {
                        ui.columns(3, |cols| {
                            // --- 1. Обложка и информация о треке ---
                            let info_col_w = cols[0].available_width();
                            let col_h = cols[0].available_height();
                            cols[0].allocate_ui_with_layout(
                                egui::vec2(info_col_w, col_h),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let cover_size = egui::vec2(56.0, 56.0);
                                    if let Some(texture) = &cover_texture {
                                        ui.add(
                                            egui::Image::new(
                                                egui::load::SizedTexture::new(
                                                    texture.id(),
                                                    cover_size,
                                                ),
                                            )
                                            .fit_to_exact_size(cover_size)
                                            .rounding(Rounding::same(theme.radius_md())),
                                        );
                                    } else {
                                        Frame::none()
                                            .fill(theme.surface)
                                            .stroke(Stroke::new(1.0_f32, theme.separator()))
                                            .rounding(Rounding::same(theme.radius_md()))
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    [56.0, 56.0],
                                                    Label::new(
                                                        RichText::new("♪")
                                                            .size(24.0)
                                                            .color(theme.text_muted),
                                                    ),
                                                );
                                            });
                                    }

                                    ui.add_space(4.0);

                                    let text_w = (ui.available_width() - 4.0).max(60.0);
                                    let text_h = stacked_text_height(ui, 14.0, 12.0, 2.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(text_w, text_h),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.add(
                                                Label::new(
                                                    RichText::new(title)
                                                        .size(14.0)
                                                        .strong()
                                                        .color(theme.text_primary),
                                                )
                                                .selectable(false)
                                                .truncate(),
                                            );
                                            ui.add(
                                                Label::new(
                                                    RichText::new(artist)
                                                        .size(12.0)
                                                        .color(theme.text_muted),
                                                )
                                                .selectable(false)
                                                .truncate(),
                                            );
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
                                    ui.add_space(12.0);

                                    // 30 + 38 + 30 + 30 + 30 + 4 * 6 = 182
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(182.0, 38.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            let prev = ui
                                                .add_sized(
                                                    [30.0, 30.0],
                                                    Button::new(
                                                        RichText::new("⏮")
                                                            .size(15.0)
                                                            .color(theme.text_primary),
                                                    )
                                                    .stroke(Stroke::NONE)
                                                    .rounding(Rounding::same(theme.radius_md())),
                                                )
                                                .on_hover_text(t.prev);
                                            if prev.clicked() {
                                                self.skip(-1);
                                            }

                                            let play_glyph =
                                                if self.player.is_playing { "⏸" } else { "▶" };
                                            let play = ui
                                                .add_sized(
                                                    [38.0, 38.0],
                                                    Button::new(
                                                        RichText::new(play_glyph)
                                                            .size(17.0)
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(theme.accent)
                                                    .stroke(Stroke::NONE)
                                                    .rounding(Rounding::same(theme.radius_pill())),
                                                )
                                                .on_hover_text(t.play_pause_tooltip);
                                            if play.clicked() {
                                                self.toggle_play();
                                            }

                                            let next = ui
                                                .add_sized(
                                                    [30.0, 30.0],
                                                    Button::new(
                                                        RichText::new("⏭")
                                                            .size(15.0)
                                                            .color(theme.text_primary),
                                                    )
                                                    .stroke(Stroke::NONE)
                                                    .rounding(Rounding::same(theme.radius_md())),
                                                )
                                                .on_hover_text(t.next);
                                            if next.clicked() {
                                                self.skip(1);
                                            }

                                            let shuffle_on = self.player.shuffle;
                                            let mut shuffle_button = Button::new(
                                                RichText::new("⇄").size(15.0).color(
                                                    if shuffle_on {
                                                        Color32::WHITE
                                                    } else {
                                                        theme.text_muted
                                                    },
                                                ),
                                            )
                                            .stroke(Stroke::NONE)
                                            .rounding(Rounding::same(theme.radius_md()));
                                            if shuffle_on {
                                                shuffle_button = shuffle_button.fill(theme.accent);
                                            }
                                            let shuffle = ui
                                                .add_sized([30.0, 30.0], shuffle_button)
                                                .on_hover_text(t.shuffle);
                                            if shuffle.clicked() {
                                                self.player.shuffle = !shuffle_on;
                                                self.persist_config();
                                            }

                                            let repeat_on = self.player.repeat_one;
                                            let mut repeat_button = Button::new(
                                                RichText::new("↻").size(16.0).color(
                                                    if repeat_on {
                                                        Color32::WHITE
                                                    } else {
                                                        theme.text_muted
                                                    },
                                                ),
                                            )
                                            .stroke(Stroke::NONE)
                                            .rounding(Rounding::same(theme.radius_md()));
                                            if repeat_on {
                                                repeat_button = repeat_button.fill(theme.accent);
                                            }
                                            let repeat = ui
                                                .add_sized([30.0, 30.0], repeat_button)
                                                .on_hover_text(t.repeat_one);
                                            if repeat.clicked() {
                                                self.player.repeat_one = !repeat_on;
                                                self.persist_config();
                                            }
                                        },
                                    );

                                    ui.add_space(5.0);

                                    let row_w = ui.available_width();
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(row_w, 20.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            let time_w = 96.0;
                                            let slider_w =
                                                (ui.available_width() - time_w - 16.0).max(80.0);
                                            ui.spacing_mut().slider_width = slider_w;

                                            let duration = duration_secs.max(1) as f32;
                                            let mut position =
                                                self.player.position_secs.clamp(0.0, duration);
                                            let response = ui.add(
                                                Slider::new(&mut position, 0.0..=duration)
                                                    .show_value(false),
                                            );

                                            if response.dragged() {
                                                self.seeking = true;
                                                self.player.position_secs = position;
                                            }
                                            if response.drag_stopped() {
                                                self.seeking = false;
                                                self.seek_to(position);
                                            }
                                            if response.changed()
                                                && !response.dragged()
                                                && !response.drag_stopped()
                                            {
                                                self.seeking = false;
                                                self.seek_to(position);
                                            }

                                            let elapsed = self.player.position_secs as u32;
                                            let time_text = format!(
                                                "{} / {}",
                                                format_time(elapsed),
                                                format_time(duration_secs)
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        Label::new(
                                                            RichText::new(time_text)
                                                                .size(12.0)
                                                                .color(theme.text_muted),
                                                        )
                                                        .selectable(false),
                                                    );
                                                },
                                            );
                                        },
                                    );
                                },
                            );

                            // --- 3. Громкость ---
                            let volume_col_w = cols[2].available_width();
                            let volume_col_h = cols[2].available_height();
                            cols[2].allocate_ui_with_layout(
                                egui::vec2(volume_col_w, volume_col_h),
                                Layout::right_to_left(Align::Center),
                                |ui| {
                                    ui.spacing_mut().slider_width = 120.0;
                                    let volume = ui.add(
                                        Slider::new(&mut self.player.volume, 0.0..=1.0)
                                            .show_value(false),
                                    );
                                    if volume.changed() {
                                        let _ = self
                                            .audio
                                            .send(AudioCommand::SetVolume(self.player.volume));
                                        self.error = None;
                                    }
                                    if volume.drag_stopped()
                                        || (volume.changed() && !volume.dragged())
                                    {
                                        self.persist_config();
                                    }
                                    ui.add_space(4.0);
                                    let icon = if self.player.volume <= 0.001 {
                                        "🔇"
                                    } else if self.player.volume < 0.5 {
                                        "🔉"
                                    } else {
                                        "🔊"
                                    };
                                    ui.add(
                                        Label::new(
                                            RichText::new(icon)
                                                .size(16.0)
                                                .color(theme.text_muted),
                                        )
                                        .selectable(false),
                                    );
                                },
                            );
                        });
                    });
            });
    }

    /// Левая боковая панель: логотип, вкладки и кнопка добавления папки.
    fn sidebar(&mut self, ctx: &egui::Context) {
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);

        egui::SidePanel::left("sidebar")
            .exact_width(200.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::none()
                    .fill(theme.bg_secondary)
                    .inner_margin(Margin::same(16.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);

                ui.add_space(6.0);
                ui.add(
                    Label::new(
                        RichText::new("NMB")
                            .size(22.0)
                            .strong()
                            .color(theme.text_primary),
                    )
                    .selectable(false),
                );
                ui.add_space(24.0);

                for tab in [
                    Tab::Library,
                    Tab::YouTube,
                    Tab::SoundCloud,
                    Tab::Queue,
                    Tab::Playlists,
                    Tab::History,
                    Tab::Settings,
                ] {
                    let label = tab.title_for(language);
                    let active = self.player.active_tab == tab;
                    let text_color = if active { theme.text_primary } else { theme.text_muted };
                    let mut button = Button::new(
                        RichText::new(label).size(14.0).color(text_color),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if active {
                        button = button.fill(theme.active());
                    }

                    let response = ui.add_sized([ui.available_width(), 38.0], button);
                    if response.clicked() {
                        self.switch_tab(tab);
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
                    let button = Button::new(
                        RichText::new(t.add_folder_button)
                            .size(13.5)
                            .color(Color32::WHITE),
                    )
                    .fill(theme.accent)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    let response = ui.add_sized([ui.available_width(), 38.0], button);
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
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(theme.bg_primary)
                    .inner_margin(Margin::same(24.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
                let tab = self.player.active_tab;

                ui.add(
                    Label::new(
                        RichText::new(tab.title_for(language))
                            .size(24.0)
                            .strong()
                            .color(theme.text_primary),
                    )
                    .selectable(false),
                );
                ui.add_space(16.0);

                // Небольшой баннер ошибки (аудио или сканирования папки).
                if let Some(message) = self.error.clone() {
                    let dismissed = Frame::none()
                        .fill(theme.active())
                        .rounding(Rounding::same(theme.radius_md()))
                        .inner_margin(Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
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
                                ui.add(
                                    Label::new(
                                        RichText::new(message).size(12.5).color(theme.text_primary),
                                    )
                                    .selectable(false),
                                );
                            });
                        })
                        .response
                        .clicked();
                    if dismissed {
                        self.error = None;
                    }
                    ui.add_space(12.0);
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
                    Tab::YouTube => self.youtube_tab_ui(ui),
                    Tab::SoundCloud => self.soundcloud_tab_ui(ui),
                    Tab::Queue => self.queue_tab_ui(ui),
                    Tab::Playlists => self.playlists_tab_ui(ui),
                    Tab::History => self.history_tab_ui(ui),
                    Tab::Settings => self.settings_tab_ui(ui),
                }
            });
    }

    fn library_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);
        tab_search_input(
            ui,
            theme,
            &mut self.search_query,
            Tab::Library.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::Library,
        );
        ui.add_space(20.0);

        if self.local_tracks.is_empty() {
            if self.is_scanning_local {
                empty_state(ui, t.scanning_folders);
            } else {
                empty_state(ui, t.no_folder_selected);
            }
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                actions = render_track_rows(
                    ui,
                    theme,
                    language,
                    &cache_dir,
                    &self.local_tracks,
                    current_source.as_ref(),
                    self.player.is_playing,
                );
            });
        if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self.local_tracks.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.play {
            self.select_track_from(TrackList::Local, index);
        }
    }

    fn youtube_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);
        let response = tab_search_input(
            ui,
            theme,
            &mut self.yt_input,
            Tab::YouTube.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::YouTube,
        );
        let submitted = response.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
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
        let cache_dir = self.config.cache_dir();
        let mut results_actions = RowActions::default();
        let mut related_actions = RowActions::default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                if !self.yt_results.is_empty() {
                    results_actions = render_track_rows(
                        ui,
                        theme,
                        language,
                        &cache_dir,
                        &self.yt_results,
                        current_source.as_ref(),
                        self.player.is_playing,
                    );
                }
                if !self.yt_related.is_empty() {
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
                    related_actions = render_track_rows(
                        ui,
                        theme,
                        language,
                        &cache_dir,
                        &self.yt_related,
                        current_source.as_ref(),
                        self.player.is_playing,
                    );
                }
            });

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
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);
        let response = tab_search_input(
            ui,
            theme,
            &mut self.sc_input,
            Tab::SoundCloud.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::SoundCloud,
        );
        let submitted = response.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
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
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                actions = render_soundcloud_rows(
                    ui,
                    theme,
                    language,
                    &cache_dir,
                    &self.sc_results,
                    current_source.as_ref(),
                    self.player.is_playing,
                );
            });

        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = self.sc_results.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.sc_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self.sc_results.get(index).cloned() {
                self.playlist_add_track = Some(track);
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

    fn queue_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);
        tab_search_input(
            ui,
            theme,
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
        ui.add_space(20.0);

        if self.queue.is_empty() {
            empty_state(ui, t.queue_empty);
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let cache_dir = self.config.cache_dir();
        let mut actions = RowActions::default();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                actions = render_track_rows(
                    ui,
                    theme,
                    language,
                    &cache_dir,
                    &self.queue,
                    current_source.as_ref(),
                    self.player.is_playing,
                );
            });
        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = self.queue.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.queue_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = self.queue.get(index).cloned() {
                self.playlist_add_track = Some(track);
            }
        } else if let Some(index) = actions.play {
            self.select_track_from(TrackList::Queue, index);
        }
    }

    fn settings_tab_ui(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.settings_tab_content(ui);
            });
    }

    fn settings_tab_content(&mut self, ui: &mut egui::Ui) {
        let language = self.config.language;
        let t = i18n::tr(language);
        let theme_snapshot = self.theme;
        let mut theme = self.theme;
        let mut changed = false;
        let mut new_language: Option<Language> = None;

        // Переключатель языка: две radio-кнопки, применяется без перезапуска.
        let mut selected_language = language;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(t.language)
                    .size(13.0)
                    .color(theme.text_muted),
            );
            ui.selectable_value(
                &mut selected_language,
                Language::En,
                t.language_english,
            );
            ui.selectable_value(
                &mut selected_language,
                Language::Ru,
                t.language_russian,
            );
        });
        if selected_language != language {
            new_language = Some(selected_language);
        }

        ui.add_space(12.0);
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

        ui.horizontal_wrapped(|ui| {
            for (name, preset) in Theme::presets() {
                let selected = preset == theme;
                let mut button = Button::new(
                    RichText::new(name)
                        .size(13.0)
                        .color(if selected { Color32::WHITE } else { theme.text_primary }),
                )
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(theme.radius_md()));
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

        ui.add_space(16.0);
        ui.label(
            RichText::new(t.colors)
                .size(15.0)
                .strong()
                .color(theme.text_primary),
        );
        ui.add_space(8.0);

        Frame::none()
            .fill(theme.surface)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(10.0, 8.0);
                egui::Grid::new("settings_theme_colors")
                    .num_columns(2)
                    .spacing([18.0, 8.0])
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
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t.rounding)
                            .size(13.0)
                            .color(theme.text_muted),
                    );
                    let rounding_changed = ui
                        .add(Slider::new(&mut theme.rounding, 0.0..=24.0).show_value(true))
                        .changed();
                    if rounding_changed {
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t.spacing)
                            .size(13.0)
                            .color(theme.text_muted),
                    );
                    let spacing_changed = ui
                        .add(Slider::new(&mut theme.spacing, 0.0..=24.0).show_value(true))
                        .changed();
                    if spacing_changed {
                        changed = true;
                    }
                });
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
                .rounding(Rounding::same(theme.radius_md())),
            )
            .clicked()
        {
            theme = Theme::mellow_dark();
            changed = true;
        }

        if changed {
            theme.sanitize();
            self.theme = theme;
            self.theme.apply(ui.ctx());
            self.persist_config();
        } else if self.theme != theme_snapshot {
            self.theme = theme_snapshot;
        }

        let cache_theme = self.theme;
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
            .rounding(Rounding::same(cache_theme.radius_md()))
            .inner_margin(Margin::same(14.0))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(breakdown)
                        .size(13.0)
                        .color(cache_theme.text_primary),
                );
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
        if let Some(language) = new_language {
            self.set_language(language);
        }
    }

    fn playlists_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
        let language = self.config.language;
        let t = i18n::tr(language);
        let response = tab_search_input(
            ui,
            theme,
            &mut self.playlist_name_input,
            Tab::Playlists.search_hint_for(language),
            &mut self.active_input_tab,
            Tab::Playlists,
        );
        let submitted = response.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter));
        ui.add_space(8.0);

        let mut create_clicked = false;
        ui.horizontal(|ui| {
            let button = Button::new(
                RichText::new(t.create_playlist)
                    .size(13.0)
                    .color(Color32::WHITE),
            )
            .fill(theme.accent)
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(theme.radius_sm()));
            if ui.add(button).clicked() {
                create_clicked = true;
            }
            if let Some(status) = self.playlist_status.clone() {
                ui.add(
                    Label::new(
                        RichText::new(status)
                            .size(12.5)
                            .color(theme.text_muted),
                    )
                    .selectable(false),
                );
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
                });
                self.selected_playlist = Some(id);
                self.playlist_name_input.clear();
                self.playlist_status = None;
                self.save_playlists();
            }
        }
        ui.add_space(12.0);

        if self.playlists.is_empty() {
            empty_state(ui, t.playlists_empty);
            return;
        }

        let current_source = self.current_track().map(|track| track.source.clone());
        let is_playing = self.player.is_playing;
        let cache_dir = self.config.cache_dir();
        let mut select_id = None;
        let mut delete_playlist = false;
        let mut play_index = None;
        let mut remove_index = None;
        let mut remove_cache_index = None;

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                for playlist in &self.playlists {
                    let active =
                        self.selected_playlist.as_deref() == Some(playlist.id.as_str());
                    let label = format!("{}  ({})", playlist.name, playlist.tracks.len());
                    let mut button = Button::new(
                        RichText::new(label)
                            .size(13.5)
                            .color(if active { theme.text_primary } else { theme.text_muted }),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if active {
                        button = button.fill(theme.active());
                    }
                    if ui
                        .add_sized([ui.available_width(), 32.0], button)
                        .clicked()
                    {
                        select_id = Some(playlist.id.clone());
                    }
                }

                ui.add_space(8.0);
                if let Some(playlist) = self
                    .playlists
                    .iter()
                    .find(|playlist| Some(playlist.id.as_str()) == self.selected_playlist.as_deref())
                {
                    ui.horizontal(|ui| {
                        ui.add(
                            Label::new(
                                RichText::new(&playlist.name)
                                    .size(16.0)
                                    .strong()
                                    .color(theme.text_primary),
                            )
                            .selectable(false),
                        );
                        let remove_playlist = Button::new(
                            RichText::new(t.delete_playlist)
                                .size(12.0)
                                .color(theme.text_muted),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add(remove_playlist).clicked() {
                            delete_playlist = true;
                        }
                    });
                    ui.add_space(4.0);
                    if playlist.tracks.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(t.playlist_empty)
                                    .size(12.5)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );
                    } else {
                        let actions = render_playlist_rows(
                            ui,
                            theme,
                            language,
                            &cache_dir,
                            &playlist.tracks,
                            current_source.as_ref(),
                            is_playing,
                        );
                        play_index = actions.play;
                        remove_index = actions.remove;
                        remove_cache_index = actions.remove_from_cache;
                    }
                }
            });

        let selected_changed = select_id.is_some();
        if let Some(id) = select_id {
            self.selected_playlist = Some(id);
        }
        let mut deleted = false;
        if delete_playlist {
            if let Some(id) = self.selected_playlist.take() {
                self.playlists.retain(|playlist| playlist.id != id);
                self.selected_playlist = self.playlists.first().map(|playlist| playlist.id.clone());
                self.save_playlists();
                deleted = true;
            }
        }
        if !deleted && !selected_changed {
            if let Some(index) = play_index {
                self.select_track_from(TrackList::Playlist, index);
            } else if let Some(index) = remove_cache_index {
                if let Some(track) = self.selected_playlist_tracks().get(index).cloned() {
                    let status = self.remove_cached_track(&track);
                    self.playlist_status = Some(status);
                }
            } else if let Some(index) = remove_index {
                if let Some(id) = self.selected_playlist.clone() {
                    if let Some(playlist) = self.playlists.iter_mut().find(|p| p.id == id) {
                        if index < playlist.tracks.len() {
                            playlist.tracks.remove(index);
                        }
                    }
                    self.save_playlists();
                }
            }
        }
    }

    fn history_tab_ui(&mut self, ui: &mut egui::Ui) {
        let theme = self.theme;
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
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                actions = render_track_rows(
                    ui,
                    theme,
                    language,
                    &cache_dir,
                    &display,
                    current_source.as_ref(),
                    self.player.is_playing,
                );
            });

        if let Some(index) = actions.remove_from_cache {
            if let Some(track) = display.get(index).cloned() {
                let status = self.remove_cached_track(&track);
                self.cache_action_status = Some(status);
            }
        } else if let Some(index) = actions.add_to_playlist {
            if let Some(track) = display.get(index).cloned() {
                self.playlist_add_track = Some(track);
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
        let theme = self.theme;
        let t = i18n::tr(self.config.language);
        let mut close = false;
        let mut add_to_id: Option<String> = None;
        let mut create_new = false;

        let playlists = &self.playlists;
        let name_input = &mut self.playlist_name_input;
        egui::Window::new(t.dialog_add_to_playlist)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.add(
                    Label::new(
                        RichText::new(format!("{} — {}", track.title, track.artist))
                            .size(13.0)
                            .color(theme.text_primary),
                    )
                    .selectable(false),
                );
                ui.add_space(6.0);
                if playlists.is_empty() {
                    ui.add(
                        Label::new(
                            RichText::new(t.playlist_dialog_empty)
                                .size(12.5)
                                .color(theme.text_muted),
                        )
                        .selectable(false),
                    );
                } else {
                    ScrollArea::vertical()
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for playlist in playlists {
                                let already = playlist
                                    .tracks
                                    .iter()
                                    .any(|item| item.source == track.source);
                                let label = if already {
                                    t.already_added
                                        .replace("{name}", &playlist.name)
                                } else {
                                    playlist.name.clone()
                                };
                                let button = Button::new(
                                    RichText::new(label).size(13.0).color(theme.text_primary),
                                )
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm()));
                                if ui.add_sized([230.0, 28.0], button).clicked() {
                                    add_to_id = Some(playlist.id.clone());
                                }
                            }
                        });
                }
                ui.add_space(8.0);
                ui.add(
                    TextEdit::singleline(name_input)
                        .hint_text(t.search_playlists)
                        .desired_width(230.0)
                        .text_color(theme.text_primary),
                );
                ui.add_space(4.0);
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
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm()));
                    if ui.add(cancel_button).clicked() {
                        close = true;
                    }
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
            });
            self.selected_playlist = Some(id);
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

fn tab_search_input(
    ui: &mut egui::Ui,
    theme: Theme,
    value: &mut String,
    hint: &str,
    active_input_tab: &mut Option<Tab>,
    tab: Tab,
) -> egui::Response {
    let response = Frame::none()
        .fill(theme.surface)
        .rounding(Rounding::same(theme.radius_md()))
        .inner_margin(Margin::symmetric(14.0, 9.0))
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
    theme: Theme,
    language: Language,
    cache_dir: &Path,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();

    for (index, track) in tracks.iter().enumerate() {
        let selected = current_source.is_some_and(|source| source == &track.source);
        let cached = cache::is_track_cached(cache_dir, track);
        let indicator = if selected {
            if is_playing {
                "⏸".to_owned()
            } else {
                "▶".to_owned()
            }
        } else {
            format!("{:02}", index + 1)
        };
        let indicator_color = if selected {
            theme.accent
        } else {
            theme.text_muted
        };
        let row_fill = if selected {
            theme.active()
        } else {
            Color32::TRANSPARENT
        };

        let mut row_play_clicked = false;
        let mut add_clicked = false;
        let mut remove_cache_clicked = false;
        Frame::none()
            .fill(row_fill)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::symmetric(14.0, 8.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add_sized(
                            [30.0, 40.0],
                            Label::new(
                                RichText::new(indicator)
                                    .size(13.0)
                                    .strong()
                                    .color(indicator_color),
                            )
                            .selectable(false),
                        );

                        let reserve = if cached { 270.0 } else { 190.0 };
                        let title_w = (ui.available_width() - reserve).max(80.0);
                        let text_h = stacked_text_height(ui, 15.0, 12.5, 2.0);
                        let title_response = ui
                            .allocate_ui_with_layout(
                                egui::vec2(title_w, text_h),
                                Layout::top_down(Align::LEFT),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.add(
                                        Label::new(
                                            RichText::new(&track.title)
                                                .size(15.0)
                                                .color(theme.text_primary),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                    ui.add(
                                        Label::new(
                                            RichText::new(&track.artist)
                                                .size(12.5)
                                                .color(theme.text_muted),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    );
                                },
                            )
                            .response
                            .interact(Sense::click());
                        if title_response.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if title_response.clicked() {
                            row_play_clicked = true;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(format_time(track.duration_secs))
                                        .size(13.0)
                                        .color(theme.text_muted),
                                )
                                .selectable(false),
                            );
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
                            if cached {
                                let cache_button = Button::new(
                                    RichText::new(t.cached_badge)
                                        .size(12.0)
                                        .color(theme.text_muted),
                                )
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm()));
                                if ui
                                    .add_sized([64.0, 28.0], cache_button)
                                    .on_hover_text(t.remove_from_cache)
                                    .clicked()
                                {
                                    remove_cache_clicked = true;
                                }
                            }
                        });
                    },
                );
            });

        if remove_cache_clicked {
            actions.remove_from_cache = Some(index);
        } else if add_clicked {
            actions.add_to_playlist = Some(index);
        } else if row_play_clicked {
            actions.play = Some(index);
        }
    }

    actions
}

fn render_soundcloud_rows(
    ui: &mut egui::Ui,
    theme: Theme,
    language: Language,
    cache_dir: &Path,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();

    for (index, track) in tracks.iter().enumerate() {
        let selected = current_source.is_some_and(|source| source == &track.source);
        let cached = cache::is_track_cached(cache_dir, track);
        let indicator = if selected {
            if is_playing {
                "⏸".to_owned()
            } else {
                "▶".to_owned()
            }
        } else {
            format!("{:02}", index + 1)
        };
        let indicator_color = if selected {
            theme.accent
        } else {
            theme.text_muted
        };
        let row_fill = if selected {
            theme.active()
        } else {
            Color32::TRANSPARENT
        };
        let mut remove_cache_clicked = false;

        Frame::none()
            .fill(row_fill)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::symmetric(14.0, 8.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add_sized(
                            [30.0, 40.0],
                            Label::new(
                                RichText::new(indicator)
                                    .size(13.0)
                                    .strong()
                                    .color(indicator_color),
                            )
                            .selectable(false),
                        );

                        let reserve = if cached { 420.0 } else { 345.0 };
                        let title_w = (ui.available_width() - reserve).max(80.0);
                        let text_h = stacked_text_height(ui, 15.0, 12.5, 2.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(title_w, text_h),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(
                                    Label::new(
                                        RichText::new(&track.title)
                                            .size(15.0)
                                            .color(theme.text_primary),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                                ui.add(
                                    Label::new(
                                        RichText::new(&track.artist)
                                            .size(12.5)
                                            .color(theme.text_muted),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                            },
                        );

                        ui.add_sized(
                            [42.0, 30.0],
                            Label::new(
                                RichText::new(format_time(track.duration_secs))
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );

                        let play_button =
                            Button::new(RichText::new(t.play).size(12.5).color(Color32::WHITE))
                                .fill(theme.accent)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([68.0, 28.0], play_button).clicked() {
                            actions.play = Some(index);
                        }

                        let queue_button = Button::new(
                            RichText::new(t.add_to_queue)
                                .size(12.5)
                                .color(theme.text_primary),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([86.0, 28.0], queue_button).clicked() {
                            actions.queue = Some(index);
                        }

                        let add_button = Button::new(
                            RichText::new(t.add_to_playlist_button)
                                .size(12.0)
                                .color(theme.text_muted),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([98.0, 28.0], add_button).clicked() {
                            actions.add_to_playlist = Some(index);
                        }

                        if cached {
                            let cache_button = Button::new(
                                RichText::new(t.cached_badge)
                                    .size(12.0)
                                    .color(theme.text_muted),
                            )
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_sized([64.0, 28.0], cache_button)
                                .on_hover_text(t.remove_from_cache)
                                .clicked()
                            {
                                remove_cache_clicked = true;
                            }
                        }
                    },
                );
            });
        if remove_cache_clicked {
            actions.remove_from_cache = Some(index);
        }
    }

    actions
}

fn render_playlist_rows(
    ui: &mut egui::Ui,
    theme: Theme,
    language: Language,
    cache_dir: &Path,
    tracks: &[Track],
    current_source: Option<&TrackSource>,
    is_playing: bool,
) -> RowActions {
    let t = i18n::tr(language);
    let mut actions = RowActions::default();

    for (index, track) in tracks.iter().enumerate() {
        let selected = current_source.is_some_and(|source| source == &track.source);
        let cached = cache::is_track_cached(cache_dir, track);
        let indicator = if selected {
            if is_playing {
                "⏸".to_owned()
            } else {
                "▶".to_owned()
            }
        } else {
            format!("{:02}", index + 1)
        };
        let indicator_color = if selected {
            theme.accent
        } else {
            theme.text_muted
        };
        let row_fill = if selected {
            theme.active()
        } else {
            Color32::TRANSPARENT
        };
        let mut remove_cache_clicked = false;

        Frame::none()
            .fill(row_fill)
            .rounding(Rounding::same(theme.radius_md()))
            .inner_margin(Margin::symmetric(14.0, 8.0))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add_sized(
                            [30.0, 40.0],
                            Label::new(
                                RichText::new(indicator)
                                    .size(13.0)
                                    .strong()
                                    .color(indicator_color),
                            )
                            .selectable(false),
                        );

                        let reserve = if cached { 320.0 } else { 245.0 };
                        let title_w = (ui.available_width() - reserve).max(80.0);
                        let text_h = stacked_text_height(ui, 15.0, 12.5, 2.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(title_w, text_h),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(
                                    Label::new(
                                        RichText::new(&track.title)
                                            .size(15.0)
                                            .color(theme.text_primary),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                                ui.add(
                                    Label::new(
                                        RichText::new(&track.artist)
                                            .size(12.5)
                                            .color(theme.text_muted),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                );
                            },
                        );

                        ui.add_sized(
                            [42.0, 30.0],
                            Label::new(
                                RichText::new(format_time(track.duration_secs))
                                    .size(13.0)
                                    .color(theme.text_muted),
                            )
                            .selectable(false),
                        );

                        let play_button =
                            Button::new(RichText::new(t.play).size(12.5).color(Color32::WHITE))
                                .fill(theme.accent)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([68.0, 28.0], play_button).clicked() {
                            actions.play = Some(index);
                        }

                        let remove_button = Button::new(
                            RichText::new(t.delete)
                                .size(12.5)
                                .color(theme.text_muted),
                        )
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(theme.radius_sm()));
                        if ui.add_sized([72.0, 28.0], remove_button).clicked() {
                            actions.remove = Some(index);
                        }

                        if cached {
                            let cache_button = Button::new(
                                RichText::new(t.cached_badge)
                                    .size(12.0)
                                    .color(theme.text_muted),
                            )
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(theme.radius_sm()));
                            if ui
                                .add_sized([64.0, 28.0], cache_button)
                                .on_hover_text(t.remove_from_cache)
                                .clicked()
                            {
                                remove_cache_clicked = true;
                            }
                        }
                    },
                );
            });
        if remove_cache_clicked {
            actions.remove_from_cache = Some(index);
        }
    }

    actions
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

impl eframe::App for MusicApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_audio_events();
        self.drain_local_scan();
        self.drain_yt_events();
        self.drain_yt_cache();
        self.drain_sc_events();
        let current = self.current_track().cloned();
        self.ensure_cover_loading(current.as_ref());
        self.drain_cover_events(ctx);

        // Порядок важен: нижняя панель занимает всю ширину окна,
        // затем боковая панель и центральная область делят оставшееся место.
        self.bottom_player(ctx);
        self.sidebar(ctx);
        self.central(ctx);
        self.playlist_add_dialog(ctx);

        // Пока трек играет или идёт сетевой запрос — обновляем UI каждые 100 мс.
        if self.player.is_playing
            || self.is_scanning_local
            || self.is_searching
            || self.is_loading_related
            || self.is_caching
            || self.sc_searching
            || self.is_sc_caching
            || self.is_loading_cover
        {
            ctx.request_repaint_after(Duration::from_millis(100));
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

/// Читает метаданные локального аудиофайла через lofty.
fn read_track(path: &Path, language: Language) -> Track {
    let mut title = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let mut artist = i18n::tr(language).unknown_artist.to_owned();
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
        }
    }

    Track {
        title,
        artist,
        duration_secs,
        source: TrackSource::Local(path.to_path_buf()),
        cover_art: None,
        cover_url: None,
    }
}

/// Точная высота двух строк (название + исполнитель) с учётом шрифтов egui.
fn format_mb(bytes: u64, unit: &str) -> String {
    format!("{:.1} {unit}", bytes as f64 / (1024.0 * 1024.0))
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
