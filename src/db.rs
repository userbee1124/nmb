use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::models::{Track, TrackSource};

/// TTL кэша онлайн-поиска (12 минут).
pub const SEARCH_CACHE_TTL_SECS: i64 = 12 * 60;
/// Предел числа записей в кэше поиска (защита от роста БД).
const SEARCH_CACHE_MAX_ROWS: i64 = 128;
/// Источник SoundCloud в таблицах `search_cache` / `tracks`.
pub const SOURCE_SOUNDCLOUD: &str = "soundcloud";
/// Источник YouTube в таблицах `search_cache` / `tracks`.
pub const SOURCE_YOUTUBE: &str = "youtube";
/// Разделитель `id` и URL SoundCloud в колонке `path_or_url`.
const SC_SEPARATOR: char = '\u{1f}';

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS tracks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    artist TEXT NOT NULL DEFAULT '',
    album TEXT NOT NULL DEFAULT '',
    duration_secs INTEGER NOT NULL DEFAULT 0,
    path_or_url TEXT NOT NULL,
    cover_url TEXT,
    is_cached INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    play_count INTEGER NOT NULL DEFAULT 0,
    last_played_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(source, path_or_url)
);

CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING fts5(
    title,
    artist,
    album,
    path_or_url,
    content='tracks',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS tracks_fts_ai AFTER INSERT ON tracks BEGIN
    INSERT INTO tracks_fts(rowid, title, artist, album, path_or_url)
    VALUES (new.id, new.title, new.artist, new.album, new.path_or_url);
END;

CREATE TRIGGER IF NOT EXISTS tracks_fts_ad AFTER DELETE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album, path_or_url)
    VALUES ('delete', old.id, old.title, old.artist, old.album, old.path_or_url);
END;

CREATE TRIGGER IF NOT EXISTS tracks_fts_au AFTER UPDATE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album, path_or_url)
    VALUES ('delete', old.id, old.title, old.artist, old.album, old.path_or_url);
    INSERT INTO tracks_fts(rowid, title, artist, album, path_or_url)
    VALUES (new.id, new.title, new.artist, new.album, new.path_or_url);
END;

CREATE TABLE IF NOT EXISTS search_cache (
    query_norm TEXT NOT NULL,
    source TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (query_norm, source)
);

CREATE INDEX IF NOT EXISTS idx_search_cache_created
    ON search_cache(created_at);

CREATE TABLE IF NOT EXISTS search_history (
    query TEXT NOT NULL,
    query_norm TEXT NOT NULL UNIQUE,
    used_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_search_history_used
    ON search_history(used_at DESC);
"#;

/// Локальное SQLite-хранилище индекса треков, кэша поиска и истории запросов.
pub struct Database {
    conn: Connection,
}

impl Database {
    /// Открывает `mellow.db` в каталоге конфигурации приложения и выполняет
    /// однократную миграцию из старых JSON-файлов, не изменяя их.
    pub fn open_default() -> Result<Self, String> {
        let dir = crate::storage::config_dir();
        std::fs::create_dir_all(&dir).map_err(|err| {
            format!(
                "Не удалось создать каталог данных {}: {err}",
                dir.display()
            )
        })?;
        let db = Self::open_path(&dir.join("mellow.db"))?;
        if let Err(err) = db.migrate_legacy_json() {
            eprintln!("[nmb][db] не удалось перенести старые JSON-данные: {err}");
        }
        Ok(db)
    }

    pub fn open_path(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Не удалось создать каталог БД {}: {err}",
                    parent.display()
                )
            })?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, String> {
        conn.busy_timeout(std::time::Duration::from_millis(2000))
            .map_err(db_err)?;
        conn.execute_batch(SCHEMA_SQL).map_err(db_err)?;
        ensure_track_history_columns(&conn).map_err(db_err)?;
        Ok(Self { conn })
    }

    fn migrate_legacy_json(&self) -> Result<(), String> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_err)?;
        if version >= 1 {
            return Ok(());
        }

        let config = crate::storage::load_config();
        let playlists = crate::storage::load_playlists();
        let history = crate::storage::load_history();
        let cache_dir = config.cache_dir();
        let now = unix_now();
        let tx = self.conn.unchecked_transaction().map_err(db_err)?;

        for track in &history {
            let is_cached = matches!(track.source, TrackSource::Local(_))
                || crate::cache::is_track_cached(&cache_dir, track);
            if is_cached {
                upsert_track_conn(&tx, track, true, now).map_err(db_err)?;
            }
        }
        for track in playlists
            .iter()
            .flat_map(|playlist| playlist.tracks.iter())
        {
            let is_cached = matches!(track.source, TrackSource::Local(_))
                || crate::cache::is_track_cached(&cache_dir, track);
            upsert_track_conn(&tx, track, is_cached, now).map_err(db_err)?;
        }

        for (index, query) in config.search_history.iter().enumerate() {
            let query = query.trim();
            if query.is_empty() {
                continue;
            }
            let query_norm = normalize_query(query);
            if query_norm.is_empty() {
                continue;
            }
            let used_at = now.saturating_sub(index as i64);
            tx.execute(
                "INSERT OR IGNORE INTO search_history (query, query_norm, used_at)
                 VALUES (?1, ?2, ?3)",
                params![query, query_norm, used_at],
            )
            .map_err(db_err)?;
        }
        trim_search_history_conn(&tx).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.conn
            .pragma_update(None, "user_version", 1)
            .map_err(db_err)?;
        Ok(())
    }

    pub fn search_tracks_fts(&self, query: &str, limit: usize) -> Result<Vec<Track>, String> {
        let match_expr = sanitize_fts_query(query);
        if match_expr.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 75) as i64;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT t.source, t.title, t.artist, t.album, t.duration_secs,
                        t.path_or_url, t.cover_url
                 FROM tracks_fts
                 JOIN tracks t ON t.id = tracks_fts.rowid
                 WHERE tracks_fts MATCH ?1
                 ORDER BY bm25(tracks_fts, 10.0, 6.0, 4.0, 2.0), t.updated_at DESC
                 LIMIT ?2",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![match_expr, limit], |row| {
                let source: String = row.get(0)?;
                let title: String = row.get(1)?;
                let artist: String = row.get(2)?;
                let album: String = row.get(3)?;
                let duration_secs: i64 = row.get(4)?;
                let path_or_url: String = row.get(5)?;
                let cover_url: Option<String> = row.get(6)?;
                Ok(decode_track(
                    &source,
                    title,
                    artist,
                    album,
                    duration_secs,
                    path_or_url,
                    cover_url,
                ))
            })
            .map_err(db_err)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row.map_err(db_err)?);
        }
        Ok(tracks)
    }

    /// Возвращает онлайн-треки, которые сейчас лежат в локальном аудиокэше.
    pub fn cached_tracks(&self) -> Result<Vec<Track>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT source, title, artist, album, duration_secs,
                        path_or_url, cover_url
                 FROM tracks
                 WHERE is_cached = 1 AND source != 'local'
                 ORDER BY updated_at DESC, title COLLATE NOCASE",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                let source: String = row.get(0)?;
                let title: String = row.get(1)?;
                let artist: String = row.get(2)?;
                let album: String = row.get(3)?;
                let duration_secs: i64 = row.get(4)?;
                let path_or_url: String = row.get(5)?;
                let cover_url: Option<String> = row.get(6)?;
                Ok(decode_track(
                    &source,
                    title,
                    artist,
                    album,
                    duration_secs,
                    path_or_url,
                    cover_url,
                ))
            })
            .map_err(db_err)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row.map_err(db_err)?);
        }
        Ok(tracks)
    }

    /// Учитывает проигрывание трека для полок «Listen Again» / «Long Time No See».
    pub fn record_track_played(
        &self,
        track: &Track,
        is_cached: bool,
        now: i64,
    ) -> Result<(), String> {
        let (source, path_or_url) = track_source_encoded(track);
        self.conn
            .execute(
                "INSERT INTO tracks (
                     source, title, artist, album, duration_secs, path_or_url,
                     cover_url, is_cached, updated_at, play_count, last_played_at
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10)
                 ON CONFLICT(source, path_or_url) DO UPDATE SET
                     title = excluded.title,
                     artist = excluded.artist,
                     album = excluded.album,
                     duration_secs = excluded.duration_secs,
                     cover_url = excluded.cover_url,
                     is_cached = excluded.is_cached,
                     updated_at = excluded.updated_at,
                     play_count = tracks.play_count + 1,
                     last_played_at = excluded.last_played_at",
                params![
                    source,
                    track.title,
                    track.artist,
                    track.album,
                    track.duration_secs as i64,
                    path_or_url,
                    track.cover_url,
                    if is_cached { 1_i64 } else { 0_i64 },
                    now,
                    now
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Треки с историей прослушиваний: чаще всего играемые и недавние.
    pub fn listen_again_tracks(
        &self,
        source: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Track>, String> {
        let limit = limit.clamp(1, 50) as i64;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT source, title, artist, album, duration_secs,
                        path_or_url, cover_url
                 FROM tracks
                 WHERE last_played_at > 0 AND (?1 IS NULL OR source = ?1)
                 ORDER BY play_count DESC, last_played_at DESC, title COLLATE NOCASE
                 LIMIT ?2",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![source, limit], |row| {
                decode_track_columns(row)
            })
            .map_err(db_err)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row.map_err(db_err)?);
        }
        Ok(tracks)
    }

    /// Треки, которые давно не проигрывались (`last_played_at < before`).
    pub fn long_time_no_see_tracks(
        &self,
        source: Option<&str>,
        before: i64,
        limit: usize,
    ) -> Result<Vec<Track>, String> {
        let limit = limit.clamp(1, 50) as i64;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT source, title, artist, album, duration_secs,
                        path_or_url, cover_url
                 FROM tracks
                 WHERE last_played_at > 0
                   AND last_played_at < ?2
                   AND (?1 IS NULL OR source = ?1)
                 ORDER BY last_played_at ASC, play_count DESC, title COLLATE NOCASE
                 LIMIT ?3",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![source, before, limit], |row| {
                decode_track_columns(row)
            })
            .map_err(db_err)?;
        let mut tracks = Vec::new();
        for row in rows {
            tracks.push(row.map_err(db_err)?);
        }
        Ok(tracks)
    }

    /// Топ артистов по истории прослушиваний для персональных запросов Home.
    pub fn top_artists(&self, limit: usize) -> Result<Vec<String>, String> {
        let limit = limit.clamp(1, 5) as i64;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT artist
                 FROM tracks
                 WHERE play_count > 0 AND TRIM(artist) != ''
                 GROUP BY LOWER(TRIM(artist))
                 ORDER BY SUM(play_count) DESC, MAX(last_played_at) DESC,
                          LOWER(TRIM(artist)) ASC
                 LIMIT ?1",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![limit], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        let mut artists = Vec::new();
        for row in rows {
            artists.push(row.map_err(db_err)?);
        }
        Ok(artists)
    }

    pub fn upsert_track(&self, track: &Track, is_cached: bool, now: i64) -> Result<(), String> {
        upsert_track_conn(&self.conn, track, is_cached, now).map_err(db_err)
    }

    pub fn upsert_tracks(&self, tracks: &[Track], cache_dir: &Path) -> Result<(), String> {
        let now = unix_now();
        let tx = self.conn.unchecked_transaction().map_err(db_err)?;
        for track in tracks {
            let is_cached = matches!(track.source, TrackSource::Local(_))
                || crate::cache::is_track_cached(cache_dir, track);
            upsert_track_conn(&tx, track, is_cached, now).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    pub fn set_track_cached(
        &self,
        track: &Track,
        cached: bool,
        now: i64,
    ) -> Result<(), String> {
        let is_cached = matches!(track.source, TrackSource::Local(_)) || cached;
        self.upsert_track(track, is_cached, now)
    }

    pub fn set_all_online_uncached(&self) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE tracks SET is_cached = 0, updated_at = ?1 WHERE source != 'local'",
                params![unix_now()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_search_cache(
        &self,
        source: &str,
        query: &str,
        now: i64,
    ) -> Result<Option<Vec<Track>>, String> {
        let query_norm = normalize_query(query);
        if query_norm.is_empty() {
            return Ok(None);
        }
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT payload_json, created_at FROM search_cache
                 WHERE query_norm = ?1 AND source = ?2",
                params![query_norm, source],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((payload, created_at)) = row else {
            return Ok(None);
        };
        if now.saturating_sub(created_at) > SEARCH_CACHE_TTL_SECS {
            self.conn
                .execute(
                    "DELETE FROM search_cache WHERE query_norm = ?1 AND source = ?2",
                    params![query_norm, source],
                )
                .map_err(db_err)?;
            return Ok(None);
        }
        match serde_json::from_str::<Vec<Track>>(&payload) {
            Ok(tracks) => Ok(Some(tracks)),
            Err(_) => {
                self.conn
                    .execute(
                        "DELETE FROM search_cache WHERE query_norm = ?1 AND source = ?2",
                        params![query_norm, source],
                    )
                    .map_err(db_err)?;
                Ok(None)
            }
        }
    }

    pub fn put_search_cache(
        &self,
        source: &str,
        query: &str,
        tracks: &[Track],
        now: i64,
    ) -> Result<(), String> {
        let query_norm = normalize_query(query);
        if query_norm.is_empty() {
            return Ok(());
        }
        let payload = serde_json::to_string(tracks)
            .map_err(|err| format!("Не удалось сериализовать кэш поиска: {err}"))?;
        self.conn
            .execute(
                "INSERT INTO search_cache (query_norm, source, payload_json, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(query_norm, source) DO UPDATE SET
                     payload_json = excluded.payload_json,
                     created_at = excluded.created_at",
                params![query_norm, source, payload, now],
            )
            .map_err(db_err)?;
        let cutoff = now.saturating_sub(SEARCH_CACHE_TTL_SECS);
        self.conn
            .execute(
                "DELETE FROM search_cache WHERE created_at < ?1",
                params![cutoff],
            )
            .map_err(db_err)?;
        self.conn
            .execute(
                "DELETE FROM search_cache WHERE rowid NOT IN (
                     SELECT rowid FROM search_cache
                     ORDER BY created_at DESC
                     LIMIT ?1
                 )",
                params![SEARCH_CACHE_MAX_ROWS],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn search_history(&self) -> Result<Vec<String>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT query FROM search_history
                 ORDER BY used_at DESC, rowid DESC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        let mut history = Vec::new();
        for row in rows {
            history.push(row.map_err(db_err)?);
        }
        Ok(history)
    }

    pub fn record_search_history(&self, query: &str, now: i64) -> Result<(), String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(());
        }
        let query_norm = normalize_query(query);
        if query_norm.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "INSERT INTO search_history (query, query_norm, used_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(query_norm) DO UPDATE SET
                     query = excluded.query,
                     used_at = excluded.used_at",
                params![query, query_norm, now],
            )
            .map_err(db_err)?;
        trim_search_history_conn(&self.conn).map_err(db_err)?;
        Ok(())
    }

    pub fn delete_search_history(&self, query: &str) -> Result<(), String> {
        let query_norm = normalize_query(query);
        if query_norm.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "DELETE FROM search_history WHERE query_norm = ?1",
                params![query_norm],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn clear_search_history(&self) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM search_history", [])
            .map_err(db_err)?;
        Ok(())
    }
}

fn db_err(err: rusqlite::Error) -> String {
    format!("SQLite: {err}")
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn normalize_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// Превращает пользовательский запрос в безопасное выражение FTS5:
/// каждый буквенно-цифровой токен цитируется и получает префиксный `*`.
pub fn sanitize_fts_query(query: &str) -> String {
    let mut terms: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            let term = std::mem::take(&mut current);
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
    }
    if !current.is_empty() && !terms.contains(&current) {
        terms.push(current);
    }
    terms.truncate(12);
    terms
        .into_iter()
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Добавляет колонки истории прослушиваний в существующие БД (миграция без потери данных).
fn ensure_track_history_columns(conn: &Connection) -> rusqlite::Result<()> {
    let mut has_play_count = false;
    let mut has_last_played_at = false;
    {
        let mut stmt = conn.prepare("PRAGMA table_info(tracks)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows {
            match name?.as_str() {
                "play_count" => has_play_count = true,
                "last_played_at" => has_last_played_at = true,
                _ => {}
            }
        }
    }
    if !has_play_count {
        conn.execute_batch(
            "ALTER TABLE tracks ADD COLUMN play_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !has_last_played_at {
        conn.execute_batch(
            "ALTER TABLE tracks ADD COLUMN last_played_at INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_tracks_last_played
             ON tracks(last_played_at DESC);",
    )?;
    Ok(())
}

fn trim_search_history_conn(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM search_history WHERE query_norm NOT IN (
             SELECT query_norm FROM search_history
             ORDER BY used_at DESC, rowid DESC
             LIMIT ?1
         )",
        params![crate::config::MAX_SEARCH_HISTORY as i64],
    )?;
    Ok(())
}

fn track_source_encoded(track: &Track) -> (&'static str, String) {
    match &track.source {
        TrackSource::Local(path) => ("local", path.to_string_lossy().into_owned()),
        TrackSource::YouTube(id) => (SOURCE_YOUTUBE, id.clone()),
        TrackSource::SoundCloud { id, url } => {
            let encoded = if url.is_empty() {
                id.clone()
            } else if id.is_empty() {
                url.clone()
            } else {
                format!("{id}{SC_SEPARATOR}{url}")
            };
            (SOURCE_SOUNDCLOUD, encoded)
        }
    }
}

fn decode_track_columns(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let source: String = row.get(0)?;
    let title: String = row.get(1)?;
    let artist: String = row.get(2)?;
    let album: String = row.get(3)?;
    let duration_secs: i64 = row.get(4)?;
    let path_or_url: String = row.get(5)?;
    let cover_url: Option<String> = row.get(6)?;
    Ok(decode_track(
        &source,
        title,
        artist,
        album,
        duration_secs,
        path_or_url,
        cover_url,
    ))
}

fn decode_track(
    source: &str,
    title: String,
    artist: String,
    album: String,
    duration_secs: i64,
    path_or_url: String,
    cover_url: Option<String>,
) -> Track {
    let source = match source {
        "local" => TrackSource::Local(PathBuf::from(path_or_url)),
        SOURCE_YOUTUBE => TrackSource::YouTube(path_or_url),
        SOURCE_SOUNDCLOUD => {
            if let Some((id, url)) = path_or_url.split_once(SC_SEPARATOR) {
                TrackSource::SoundCloud {
                    id: id.to_owned(),
                    url: url.to_owned(),
                }
            } else {
                TrackSource::SoundCloud {
                    id: path_or_url.clone(),
                    url: path_or_url,
                }
            }
        }
        _ => TrackSource::YouTube(path_or_url),
    };
    Track {
        title,
        artist,
        album,
        duration_secs: duration_secs.max(0) as u32,
        source,
        cover_art: None,
        cover_url,
    }
}

fn upsert_track_conn(
    conn: &Connection,
    track: &Track,
    is_cached: bool,
    now: i64,
) -> rusqlite::Result<()> {
    let (source, path_or_url) = track_source_encoded(track);
    conn.execute(
        "INSERT INTO tracks (
             source, title, artist, album, duration_secs, path_or_url,
             cover_url, is_cached, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(source, path_or_url) DO UPDATE SET
             title = excluded.title,
             artist = excluded.artist,
             album = excluded.album,
             duration_secs = excluded.duration_secs,
             cover_url = excluded.cover_url,
             is_cached = excluded.is_cached,
             updated_at = excluded.updated_at",
        params![
            source,
            track.title,
            track.artist,
            track.album,
            track.duration_secs as i64,
            path_or_url,
            track.cover_url,
            if is_cached { 1_i64 } else { 0_i64 },
            now
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str, album: &str, source: TrackSource) -> Track {
        Track {
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: album.to_owned(),
            duration_secs: 180,
            source,
            cover_art: None,
            cover_url: None,
        }
    }

    #[test]
    fn fts_query_sanitization_and_prefix_search() {
        let db = Database::open_in_memory().unwrap();
        let now = 1_000;
        db.upsert_track(
            &track(
                "Daft Punk - Around the World (Remix)",
                "Daft Punk",
                "Homework",
                TrackSource::Local(PathBuf::from("/music/daft_punk_remix.mp3")),
            ),
            true,
            now,
        )
        .unwrap();
        db.upsert_track(
            &track(
                "Jazz Collection",
                "Miles Davis",
                "Kind of Blue",
                TrackSource::Local(PathBuf::from("/music/jazz.mp3")),
            ),
            true,
            now,
        )
        .unwrap();

        assert_eq!(
            sanitize_fts_query("a-b (remix)"),
            "\"a\"* \"b\"* \"remix\"*"
        );
        assert_eq!(
            sanitize_fts_query("AND OR NOT \"*()"),
            "\"and\"* \"or\"* \"not\"*"
        );

        let remix = db.search_tracks_fts("daft (remix)", 10).unwrap();
        assert_eq!(remix.len(), 1);
        assert_eq!(remix[0].title, "Daft Punk - Around the World (Remix)");
        let prefix = db.search_tracks_fts("jaz", 10).unwrap();
        assert_eq!(prefix.len(), 1);
        assert_eq!(prefix[0].artist, "Miles Davis");
        assert!(db.search_tracks_fts("a-b (remix)", 10).unwrap().is_empty());
    }

    #[test]
    fn search_cache_respects_ttl_and_sources() {
        let db = Database::open_in_memory().unwrap();
        let sc_track = track(
            "SC Song",
            "Artist",
            "",
            TrackSource::SoundCloud {
                id: "sc-1".to_owned(),
                url: "https://soundcloud.com/a/b".to_owned(),
            },
        );
        db.put_search_cache(SOURCE_SOUNDCLOUD, "Daft Punk", &[sc_track], 1000)
            .unwrap();
        assert_eq!(
            db.get_search_cache(SOURCE_SOUNDCLOUD, " daft punk ", 1000 + 60)
                .unwrap()
                .unwrap()
                .len(),
            1
        );
        assert!(db
            .get_search_cache(SOURCE_YOUTUBE, "daft punk", 1060)
            .unwrap()
            .is_none());
        assert!(db
            .get_search_cache(
                SOURCE_SOUNDCLOUD,
                "daft punk",
                1000 + SEARCH_CACHE_TTL_SECS + 1
            )
            .unwrap()
            .is_none());
        let cached = db
            .get_search_cache(SOURCE_SOUNDCLOUD, "daft punk", 2000)
            .unwrap();
        assert!(cached.is_none());
    }

    #[test]
    fn play_history_shelves_sort_filter_and_limit() {
        let db = Database::open_in_memory().unwrap();
        let local_a = track(
            "Local A",
            "Artist",
            "",
            TrackSource::Local(PathBuf::from("/music/a.mp3")),
        );
        let local_old = track(
            "Local Old",
            "Artist",
            "",
            TrackSource::Local(PathBuf::from("/music/old.mp3")),
        );
        let sc = track(
            "SC Track",
            "Artist",
            "",
            TrackSource::SoundCloud {
                id: "sc-1".to_owned(),
                url: "https://soundcloud.com/a/b".to_owned(),
            },
        );
        let yt = track(
            "YT Track",
            "Artist",
            "",
            TrackSource::YouTube("yt-1".to_owned()),
        );
        db.record_track_played(&local_a, true, 100).unwrap();
        db.record_track_played(&local_a, true, 500).unwrap();
        db.record_track_played(&local_old, true, 50).unwrap();
        db.record_track_played(&sc, true, 200).unwrap();
        db.record_track_played(&yt, true, 300).unwrap();

        let listen = db.listen_again_tracks(None, 2).unwrap();
        assert_eq!(listen.len(), 2);
        assert_eq!(listen[0].title, "Local A");
        assert_eq!(listen[1].title, "YT Track");

        let youtube = db.listen_again_tracks(Some(SOURCE_YOUTUBE), 10).unwrap();
        assert_eq!(youtube.len(), 1);
        assert_eq!(youtube[0].title, "YT Track");

        let old = db.long_time_no_see_tracks(None, 550, 10).unwrap();
        assert_eq!(
            old.iter().map(|item| item.title.as_str()).collect::<Vec<_>>(),
            vec!["Local Old", "SC Track", "YT Track", "Local A"]
        );
        let old_recent = db.long_time_no_see_tracks(None, 250, 10).unwrap();
        assert_eq!(
            old_recent
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Local Old", "SC Track"]
        );
        let old_sc = db
            .long_time_no_see_tracks(Some(SOURCE_SOUNDCLOUD), 250, 10)
            .unwrap();
        assert_eq!(old_sc.len(), 1);
        assert_eq!(old_sc[0].title, "SC Track");
        assert!(db.long_time_no_see_tracks(None, 10, 10).unwrap().is_empty());

        let top = db.top_artists(5).unwrap();
        assert_eq!(top, vec!["Artist".to_owned()]);
    }

    #[test]
    fn top_artists_orders_by_play_count_and_recency() {
        let db = Database::open_in_memory().unwrap();
        let make = |title: &str, artist: &str| {
            track(
                title,
                artist,
                "",
                TrackSource::YouTube(format!("{artist}-{title}")),
            )
        };
        db.record_track_played(&make("a1", "Alpha"), true, 100)
            .unwrap();
        db.record_track_played(&make("a2", "alpha"), true, 200)
            .unwrap();
        db.record_track_played(&make("b1", "Beta"), true, 300)
            .unwrap();
        db.record_track_played(&make("c1", "Gamma"), true, 400)
            .unwrap();
        let top = db.top_artists(2).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].to_lowercase(), "alpha");
        assert_eq!(top[1], "Gamma");
    }

    #[test]
    fn cached_tracks_exclude_local_library() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_track(
            &track(
                "Local",
                "Artist",
                "",
                TrackSource::Local(PathBuf::from("/music/local.mp3")),
            ),
            true,
            10,
        )
        .unwrap();
        db.upsert_track(
            &track(
                "Cached SC",
                "Artist",
                "",
                TrackSource::SoundCloud {
                    id: "sc1".to_owned(),
                    url: "https://soundcloud.com/a/b".to_owned(),
                },
            ),
            true,
            10,
        )
        .unwrap();
        db.upsert_track(
            &track(
                "Uncached YT",
                "Artist",
                "",
                TrackSource::YouTube("yt1".to_owned()),
            ),
            false,
            10,
        )
        .unwrap();
        let cached = db.cached_tracks().unwrap();
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].title, "Cached SC");
    }

    #[test]
    fn search_history_is_unique_bounded_and_editable() {
        let db = Database::open_in_memory().unwrap();
        for index in 0..25 {
            db.record_search_history(&format!("Query {index}"), 1000 + index)
                .unwrap();
        }
        let history = db.search_history().unwrap();
        assert_eq!(history.len(), crate::config::MAX_SEARCH_HISTORY);
        assert_eq!(history.first().unwrap(), "Query 24");
        assert_eq!(history.last().unwrap(), "Query 5");

        db.record_search_history("query 5", 2000).unwrap();
        let history = db.search_history().unwrap();
        assert_eq!(history.len(), crate::config::MAX_SEARCH_HISTORY);
        assert_eq!(history.first().unwrap(), "query 5");
        assert_eq!(
            history
                .iter()
                .filter(|item| item.eq_ignore_ascii_case("query 5"))
                .count(),
            1
        );

        db.delete_search_history("QUERY 5").unwrap();
        assert!(!db.search_history().unwrap().iter().any(|item| item == "query 5"));
        db.clear_search_history().unwrap();
        assert!(db.search_history().unwrap().is_empty());
    }
}
