# Mellow (nmb) — Agent Rules

## Project Layout
- `Cargo.toml` / `Cargo.lock` — Rust workspace/dependencies (`egui`/`eframe`, `rodio`, `souvlaki`, `serde_json`, `yt-dlp` in `PATH`).
- `src/` — application source code.
  - `main.rs` — entry point.
  - `app.rs` — UI state, navigation, layouts, hotkeys (high risk — minimal diffs only).
  - `audio.rs` — `rodio` playback, background end-of-track watcher.
  - `media_keys.rs` — MPRIS integration (`souvlaki`).
  - `covers.rs` / `cache.rs` — two-tier cover cache (memory + disk), worker pool, thumbnails.
  - `lyrics.rs` — background lyrics fetch (`lrclib.net`).
  - `soundcloud.rs` / `youtube.rs` — online search/streaming via `yt-dlp`.
  - `models.rs` / `storage.rs` / `config.rs` — data models & JSON persistence.
  - `theme.rs` / `i18n.rs` — sharp visual styling & EN/RU localization.
- `release/` and `nmb-linux-x86_64.tar.gz` — Linux release packaging artifacts (do not commit unless explicitly asked).

## Strict Editing Rules
- **No full-file rewrites:** make minimal, targeted diffs, especially in `src/app.rs`.
- **Protected modules:** do not refactor or break `audio.rs`, `media_keys.rs`, `storage.rs`, `config.rs`, `theme.rs`, `i18n.rs`, or JSON backwards compatibility (`#[serde(default)]` for optional fields).
- **No untracked backups:** do not create `src_backup*` directories; use Git instead.

## UI & UX Invariants
- Sharp, minimalist geometry; no rounded/pill/blob controls or thick white slider outlines.
- When `now_playing_open == true`, **do not** render the main bottom bar.
- Now Playing transport buttons: only `Prev`, `Play/Pause`, `Next` (no `Stop`, no `Repeat`).
- Lyrics panel is rendered **only** when toggled on AND non-empty lyrics exist.
- Hotkeys fire only when `!ctx.wants_keyboard_input()`.
- Playback auto-advance must not depend solely on `egui::App::update()` being focused (must work on hidden workspaces / alt-tabbed).

## Performance & Memory Rules
- Keep cover textures bounded (LRU/cap) and downscaled for lists/cards.
- Deduplicate in-flight cover requests and always call `ctx.request_repaint()` when async data arrives.
- Avoid heavy synchronous decoding or cloning large `Vec<Track>` inside `update()` on playlist clicks.

## Verification (Mandatory Before Committing)
1. `cargo test`
2. `cargo build --release` (must compile with zero errors; fix new warnings).

## Git & Versioning Workflow
- **Versioning:** follow SemVer patch bumps from the latest tag (e.g., `v0.1.4` -> `v0.1.5` -> `v0.1.6`).
- **Auto-commit (local only):** after verification passes, commit changes cleanly with a Conventional Commit message (`feat:`, `fix:`, `perf:`, `refactor:`). Do not commit `target/`, `release/`, or `*.tar.gz`.
- **No auto-push / no auto-release:** do NOT run `git push`, `git tag`, or `gh release create` unless the user explicitly asks to push or publish a release.
