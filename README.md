# NMB

A lightweight desktop music player written in Rust.

## Features

- Local music playback
- YouTube integration
- SoundCloud integration
- Playlist management
- Playback queue
- Listening history
- Lyrics support via LRCLIB
- Album artwork
- Desktop media controls
- Customizable themes and settings

## Tech Stack

| Technology | Purpose |
|---|---|
| Rust | Programming language |
| egui / eframe | Graphical interface |
| Rodio | Audio playback |
| yt-dlp | Online music sources |
| Lofty | Audio metadata |
| Serde | Serialization |

## Installation

### Build from source

Requirements:
- Rust and Cargo
- ALSA development libraries
- D-Bus and graphics dependencies
- yt-dlp
- curl

Clone the repository:

```bash
git clone https://github.com/userbee1124/nmb.git
cd nmb
