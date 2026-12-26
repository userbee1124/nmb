//! Загрузка текстов песен с lrclib.net в фоне (без блокировки UI).
//!
//! Сетевой запрос выполняется через системный `curl`, а результат
//! возвращается вызывающему коду через канал `mpsc`.

use std::process::Command;

use crate::models::{Track, TrackSource};

const API_BASE: &str = "https://lrclib.net/api";
const USER_AGENT: &str = "NMB/0.1 (local music player)";
const REQUEST_TIMEOUT_SECS: &str = "12";

/// Стабильный ключ трека для кэша текстов.
pub fn track_key(track: &Track) -> String {
    let source = match &track.source {
        TrackSource::Local(path) => format!("local:{}", path.display()),
        TrackSource::YouTube(id) => format!("yt:{id}"),
        TrackSource::SoundCloud { id, .. } => format!("sc:{id}"),
    };
    format!("{source}|{}|{}", track.artist.trim(), track.title.trim())
}

/// Кодирует строку для query-параметра URL.
pub fn url_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(*byte as char);
            }
            b' ' => encoded.push_str("%20"),
            other => {
                encoded.push('%');
                encoded.push_str(&format!("{other:02X}"));
            }
        }
    }
    encoded
}

fn request_url(endpoint: &str, artist: &str, title: &str) -> String {
    format!(
        "{API_BASE}/{endpoint}?artist_name={}&track_name={}",
        url_encode(artist.trim()),
        url_encode(title.trim())
    )
}

fn curl_get(url: &str) -> Result<String, String> {
    let output = Command::new("curl")
        .arg("--silent")
        .arg("--show-error")
        .arg("--fail")
        .arg("--location")
        .arg("--max-time")
        .arg(REQUEST_TIMEOUT_SECS)
        .arg("--user-agent")
        .arg(USER_AGENT)
        .arg(url)
        .output()
        .map_err(|err| format!("failed to run curl: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "lrclib request failed ({}): {}",
            output.status,
            stderr.trim()
        ));
    }

    String::from_utf8(output.stdout).map_err(|err| format!("invalid UTF-8 response: {err}"))
}

fn is_lrc_timestamp(token: &str) -> bool {
    !token.is_empty()
        && token.contains(':')
        && token
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ':' | '.' | ','))
}

fn is_lrc_metadata(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    [
        "ar:", "ti:", "al:", "au:", "by:", "offset:", "re:", "ve:", "length:", "id:", "lang:",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn drop_lrc_tag(token: &str) -> bool {
    let token = token.trim();
    token.is_empty() || is_lrc_timestamp(token) || is_lrc_metadata(token)
}

/// Убирает LRC-таймкоды и служебные теги из `syncedLyrics`.
pub fn strip_lrc_timestamps(input: &str) -> String {
    let mut lines = Vec::new();
    for raw_line in input.lines() {
        let chars: Vec<char> = raw_line.chars().collect();
        let mut output = String::new();
        let mut index = 0;
        while index < chars.len() {
            let current = chars[index];
            if current == '[' || current == '<' {
                let close = if current == '[' { ']' } else { '>' };
                if let Some(offset) = chars[index + 1..]
                    .iter()
                    .position(|character| *character == close)
                {
                    let end = index + 1 + offset;
                    let tag: String = chars[index + 1..end].iter().collect();
                    if drop_lrc_tag(&tag) {
                        index = end + 1;
                        continue;
                    }
                }
            }
            output.push(current);
            index += 1;
        }
        lines.push(output.trim_end().to_owned());
    }

    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn extract_lyrics_from_item(item: &serde_json::Value) -> Option<String> {
    if let Some(plain) = item.get("plainLyrics").and_then(serde_json::Value::as_str) {
        let plain = plain.trim();
        if !plain.is_empty() {
            return Some(plain.to_owned());
        }
    }
    if let Some(synced) = item.get("syncedLyrics").and_then(serde_json::Value::as_str) {
        let stripped = strip_lrc_timestamps(synced);
        if !stripped.trim().is_empty() {
            return Some(stripped);
        }
    }
    None
}

fn fetch_from_get(artist: &str, title: &str) -> Option<String> {
    let body = curl_get(&request_url("get", artist, title)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    extract_lyrics_from_item(&value)
}

fn fetch_from_search(artist: &str, title: &str) -> Option<String> {
    let body = curl_get(&request_url("search", artist, title)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    let items = value.as_array()?;
    items.iter().find_map(extract_lyrics_from_item)
}

/// Ищет текст песни на lrclib.net. Сначала `/api/get`, затем `/api/search`.
pub fn fetch_lyrics(artist: &str, title: &str) -> Option<String> {
    let artist = artist.trim();
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    fetch_from_get(artist, title).or_else(|| fetch_from_search(artist, title))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encode_escapes_query_values() {
        assert_eq!(
            url_encode("Daft Punk & Co / 100%"),
            "Daft%20Punk%20%26%20Co%20%2F%20100%25"
        );
    }

    #[test]
    fn strip_lrc_timestamps_removes_tags_and_keeps_text() {
        let synced = "[ar:Artist]\n[00:01.20]Hello [00:02.50]world\n[00:03.00]\n<00:04.00>Again";
        assert_eq!(strip_lrc_timestamps(synced), "Hello world\n\nAgain");
    }

    #[test]
    fn extract_prefers_plain_and_falls_back_to_synced() {
        let plain: serde_json::Value = serde_json::from_str(
            r#"{"plainLyrics":"Plain text","syncedLyrics":"[00:01.00]Synced text"}"#,
        )
        .unwrap();
        assert_eq!(
            extract_lyrics_from_item(&plain).as_deref(),
            Some("Plain text")
        );

        let synced: serde_json::Value =
            serde_json::from_str(r#"{"plainLyrics":null,"syncedLyrics":"[00:01.00]Synced text"}"#)
                .unwrap();
        assert_eq!(
            extract_lyrics_from_item(&synced).as_deref(),
            Some("Synced text")
        );

        let empty: serde_json::Value = serde_json::from_str("{}").unwrap();
        assert_eq!(extract_lyrics_from_item(&empty), None);
    }
}
