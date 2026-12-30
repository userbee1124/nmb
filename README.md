# NMB

**NMB** — lightweight desktop music player written in Rust. Designed for simplicity, performance, and a clean user experience.

Screenshots:
<img width="1920" height="1080" alt="shot-20261228-084806" src="https://github.com/user-attachments/assets/c66f709b-2d8d-45b0-90f6-00ae5f292b2f" />
<img width="1920" height="1080" alt="shot-20261228-084802" src="https://github.com/user-attachments/assets/461c947f-e4bc-4055-83a7-dd31aa3280b2" />

## Features

- 🎵 Local music playback
- ▶️ YouTube integration
- ☁️ SoundCloud integration
- 📃 Playlist management
- 🎧 Playback queue
- 🕘 Listening history
- 🎤 Lyrics support via LRCLIB
- 🖼️ Album artwork
- 🎛️ Desktop media controls
- 🎨 Customizable themes and settings
- 📥 Cache download progress bar (downloaded/total, MB/s, ETA)
- 🏠 Home source filters (`All` / `YouTube` / `SoundCloud`, result limit 50)
- 🎠 `Listen Again` and `Long Time No See` carousels from local SQLite history
- 🌐 `Community Playlists` shelf personalized by history/likes with 2×2 collage covers

## Tech Stack

| Technology | Purpose |
|---|---|
| Rust | Main programming language |
| egui / eframe | Graphical user interface |
| Rodio | Audio playback |
| yt-dlp | Online media integration |
| Lofty | Audio metadata |
| Serde | Serialization and configuration |

## Installation

### Requirements

- Rust
- Cargo
- ALSA
- D-Bus
- yt-dlp
- curl

### Build from source

```bash
git clone https://github.com/userbee1124/nmb.git
cd nmb
cargo build --release
```

### Run

```bash
./target/release/nmb
```

### AppImage (local build)

Nix flakes and Cachix packaging were removed. Run one command (requires `appimagetool` or `linuxdeploy`; `yt-dlp` must be installed in the system for online streaming):

```bash
./packaging/appimage/build.sh
```

Output: `dist/nmb-x86_64.AppImage`. If `appimagetool` is missing, the script prints the download hint.


# NMB — Русская версия

**NMB** — лёгкий настольный музыкальный плеер, написанный на Rust. Проект ориентирован на простоту, производительность и удобство использования.

## Возможности

- 🎵 Воспроизведение локальной музыки
- ▶️ Интеграция с YouTube
- ☁️ Интеграция с SoundCloud
- 📃 Управление плейлистами
- 🎧 Очередь воспроизведения
- 🕘 История прослушивания
- 🎤 Отображение текстов песен через LRCLIB
- 🖼️ Обложки альбомов
- 🎛️ Системное управление воспроизведением
- 🎨 Настраиваемые темы и параметры
- 📥 Прогресс-бар кэширования (скачано/всего, MB/s, ETA)
- 🏠 Фильтр источников на `Home` (`All` / `YouTube` / `SoundCloud`, лимит выдачи 50)
- 🎠 Карусели `Listen Again` и `Long Time No See` на базе локальной истории SQLite
- 🌐 Полка `Community Playlists` с персонализацией по истории/лайкам и коллажами 2×2

## Технологический стек

| Технология | Назначение |
|---|---|
| Rust | Основной язык программирования |
| egui / eframe | Графический интерфейс |
| Rodio | Воспроизведение аудио |
| yt-dlp | Интеграция с онлайн-медиа |
| Lofty | Работа с метаданными аудиофайлов |
| Serde | Сериализация и конфигурация |

## Установка

### Зависимости

- Rust
- Cargo
- ALSA
- D-Bus
- yt-dlp
- curl

### Сборка из исходного кода

```bash
git clone https://github.com/userbee1124/nmb.git
cd nmb
cargo build --release
```

### Запуск

```bash
./target/release/nmb
```

### AppImage (локальная сборка)

Nix flakes и Cachix удалены. Сборка одной командой (нужен `appimagetool` или `linuxdeploy`; для онлайн-стриминга `yt-dlp` должен быть установлен в системе):

```bash
./packaging/appimage/build.sh
```

Результат: `dist/nmb-x86_64.AppImage`. Если `appimagetool` не найден, скрипт выведет подсказку со ссылкой на скачивание.
