use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align, Button, Color32, ColorImage, CursorIcon, FontId, Frame, Label, Layout, Margin,
    RichText, Rounding, ScrollArea, Sense, Slider, Stroke, TextEdit, TextureHandle, TextureOptions,
};
use lofty::prelude::*;
use walkdir::WalkDir;

use crate::audio::{spawn_audio_engine, AudioCommand, AudioEngine, AudioEvent};
use crate::models::{format_time, PlayerState, Tab, Track, TrackSource};
use crate::theme::Theme;

/// Приложение плеера: хранит тему, состояние плеера и строку поиска.
pub struct MusicApp {
    theme: Theme,
    player: PlayerState,
    search_query: String,
    /// Аудио-движок, работающий в отдельном потоке.
    audio: AudioEngine,
    /// Последняя ошибка аудио/сканирования для отображения в баннере.
    error: Option<String>,
    /// Есть ли активный поток в аудио-движке для текущего трека.
    started: bool,
    /// Кэш обложек по пути к файлу (`None` — обложки нет или не декодируется).
    cover_cache: HashMap<PathBuf, Option<TextureHandle>>,
    /// Пользователь в данный момент перетаскивает ползунок прогресса.
    seeking: bool,
}

impl MusicApp {
    pub fn new(theme: Theme) -> Self {
        let audio = spawn_audio_engine();
        let _ = audio.send(AudioCommand::SetVolume(0.7));

        Self {
            theme,
            audio,
            player: PlayerState::default(),
            search_query: String::new(),
            error: None,
            started: false,
            cover_cache: HashMap::new(),
            seeking: false,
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

    /// Возвращает текстуру обложки трека: декодирует байты и кэширует результат.
    fn cover_texture(&mut self, ctx: &egui::Context, track: &Track) -> Option<TextureHandle> {
        let TrackSource::Local(path) = &track.source else {
            return None;
        };
        if let Some(cached) = self.cover_cache.get(path) {
            return cached.clone();
        }

        let texture = track.cover_art.as_deref().and_then(|bytes| {
            let decoded = image::load_from_memory(bytes).ok()?;
            let rgba = decoded.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            let name = format!("cover:{}", path.display());
            Some(ctx.load_texture(name, color_image, TextureOptions::LINEAR))
        });

        self.cover_cache.insert(path.clone(), texture.clone());
        texture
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

        match source {
            TrackSource::Local(path) => {
                self.error = None;
                self.player.position_secs = 0.0;
                if self.audio.send(AudioCommand::Play(path)) {
                    self.player.is_playing = true;
                    self.started = true;
                } else {
                    self.player.is_playing = false;
                    self.started = false;
                    self.error = Some("Аудио-поток завершён".to_owned());
                }
            }
            TrackSource::YouTube(_) => {
                self.player.is_playing = false;
                self.started = false;
                self.error = Some("YouTube-треки пока не воспроизводятся".to_owned());
            }
        }
    }

    fn stop_audio(&mut self) {
        let _ = self.audio.send(AudioCommand::Stop);
        self.started = false;
        self.player.is_playing = false;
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
        self.player.current_track = Some(next);
        self.play_current();
    }

    fn select_track(&mut self, index: usize) {
        if index >= self.player.playlist.len() {
            return;
        }
        if self.player.current_track == Some(index) {
            self.toggle_play();
        } else {
            self.stop_audio();
            self.player.current_track = Some(index);
            self.play_current();
        }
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
                }
                AudioEvent::Error(message) => {
                    // Показываем ошибку в баннере. При сбое запуска следом
                    // приходит Finished, который сбрасывает состояние.
                    self.error = Some(message);
                }
            }
        }
    }

    /// Рекурсивно сканирует папку, читает метаданные через lofty
    /// и добавляет новые аудиофайлы в библиотеку.
    fn add_folder(&mut self, folder: PathBuf) {
        let existing: HashSet<PathBuf> = self
            .player
            .playlist
            .iter()
            .filter_map(|track| match &track.source {
                TrackSource::Local(path) => Some(path.clone()),
                TrackSource::YouTube(_) => None,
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
            found.push(read_track(path));
        }

        let added = found.len();
        self.player.playlist.extend(found);
        if added == 0 {
            self.error = Some(format!(
                "В папке {} не найдено новых аудиофайлов",
                folder.display()
            ));
        } else {
            self.error = None;
            self.cover_cache.clear();
        }
    }

    /// Нижняя панель плеера: обложка, управление и громкость.
    fn bottom_player(&mut self, ctx: &egui::Context) {
        let theme = self.theme;
        let current = self.current_track().cloned();
        let cover_texture = current
            .as_ref()
            .and_then(|track| self.cover_texture(ctx, track));
        let duration_secs = current
            .as_ref()
            .map(|track| track.duration_secs)
            .unwrap_or(0);
        let (title, artist) = match current.as_ref() {
            Some(track) => (track.title.as_str(), track.artist.as_str()),
            None => ("Ничего не играет", "Выберите трек из списка"),
        };

        egui::TopBottomPanel::bottom("bottom_player")
            .exact_height(80.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::none().fill(theme.bg_player))
            .show(ctx, |ui| {
                // Тонкая линия-разделитель ровно по верхнему краю панели.
                let panel_rect = ui.max_rect();
                ui.painter().hline(
                    panel_rect.x_range(),
                    panel_rect.top() + 0.5,
                    Stroke::new(1.0_f32, theme.separator),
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
                                    if let Some(texture) = &cover_texture {
                                        let cover_size = egui::vec2(44.0, 44.0);
                                        ui.add(
                                            egui::Image::new(
                                                egui::load::SizedTexture::new(
                                                    texture.id(),
                                                    cover_size,
                                                ),
                                            )
                                            .fit_to_exact_size(cover_size)
                                            .rounding(Rounding::same(theme.radius_md)),
                                        );
                                    } else {
                                        Frame::none()
                                            .fill(theme.accent)
                                            .rounding(Rounding::same(theme.radius_md))
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    [44.0, 44.0],
                                                    Label::new(
                                                        RichText::new("♪")
                                                            .size(22.0)
                                                            .color(Color32::WHITE),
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
                                                        .color(theme.text),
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
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.add_space(8.0);

                                    // 36 + 8 + 40 + 8 + 36 = 128
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(128.0, 40.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            let prev = ui.add_sized(
                                                [36.0, 36.0],
                                                Button::new(
                                                    RichText::new("⏮")
                                                        .size(16.0)
                                                        .color(theme.text),
                                                )
                                                .stroke(Stroke::NONE)
                                                .rounding(Rounding::same(theme.radius_md)),
                                            );
                                            if prev.clicked() {
                                                self.skip(-1);
                                            }

                                            let play_glyph =
                                                if self.player.is_playing { "⏸" } else { "▶" };
                                            let play = ui.add_sized(
                                                [40.0, 40.0],
                                                Button::new(
                                                    RichText::new(play_glyph)
                                                        .size(17.0)
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(theme.accent)
                                                .stroke(Stroke::NONE)
                                                .rounding(Rounding::same(theme.radius_pill)),
                                            );
                                            if play.clicked() {
                                                self.toggle_play();
                                            }

                                            let next = ui.add_sized(
                                                [36.0, 36.0],
                                                Button::new(
                                                    RichText::new("⏭")
                                                        .size(16.0)
                                                        .color(theme.text),
                                                )
                                                .stroke(Stroke::NONE)
                                                .rounding(Rounding::same(theme.radius_md)),
                                            );
                                            if next.clicked() {
                                                self.skip(1);
                                            }
                                        },
                                    );

                                    ui.add_space(4.0);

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

        egui::SidePanel::left("sidebar")
            .exact_width(200.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::none()
                    .fill(theme.bg_sidebar)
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
                            .color(theme.text),
                    )
                    .selectable(false),
                );
                ui.add_space(24.0);

                for (tab, label) in [
                    (Tab::Library, "Библиотека"),
                    (Tab::YouTube, "YouTube"),
                    (Tab::Queue, "Очередь"),
                ] {
                    let active = self.player.active_tab == tab;
                    let text_color = if active { theme.text } else { theme.text_muted };
                    let mut button = Button::new(
                        RichText::new(label).size(14.0).color(text_color),
                    )
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm));
                    if active {
                        button = button.fill(theme.active);
                    }

                    let response = ui.add_sized([ui.available_width(), 38.0], button);
                    if response.clicked() {
                        self.player.active_tab = tab;
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
                    let button = Button::new(
                        RichText::new("+  Добавить папку")
                            .size(13.5)
                            .color(Color32::WHITE),
                    )
                    .fill(theme.accent)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(theme.radius_sm));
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

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(theme.bg)
                    .inner_margin(Margin::same(24.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
                let tab = self.player.active_tab;

                ui.add(
                    Label::new(
                        RichText::new(tab.title())
                            .size(24.0)
                            .strong()
                            .color(theme.text),
                    )
                    .selectable(false),
                );
                ui.add_space(16.0);

                // Чистое поле поиска: без вложенной тёмной рамки TextEdit.
                Frame::none()
                    .fill(theme.surface)
                    .rounding(Rounding::same(theme.radius_md))
                    .inner_margin(Margin::symmetric(14.0, 9.0))
                    .show(ui, |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.search_query)
                                .hint_text(tab.search_hint())
                                .frame(false)
                                .margin(Margin::ZERO)
                                .desired_width(f32::INFINITY)
                                .text_color(theme.text),
                        );
                    });

                // Небольшой баннер ошибки (аудио или сканирования папки).
                if let Some(message) = self.error.clone() {
                    let dismissed = Frame::none()
                        .fill(theme.active)
                        .rounding(Rounding::same(theme.radius_md))
                        .inner_margin(Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new("Ошибка")
                                            .size(12.5)
                                            .strong()
                                            .color(theme.accent),
                                    )
                                    .selectable(false),
                                );
                                ui.add(
                                    Label::new(
                                        RichText::new(message).size(12.5).color(theme.text),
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

                ui.add_space(20.0);

                if self.player.playlist.is_empty() {
                    let hint = match tab {
                        Tab::Library => "Папка не выбрана — нажмите \"Добавить папку\"",
                        Tab::YouTube => "Вставьте ссылку на YouTube…",
                        Tab::Queue => "Очередь пуста",
                    };
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), ui.available_height()),
                        Layout::centered_and_justified(egui::Direction::TopDown),
                        |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(hint).size(15.0).color(theme.text_muted),
                                )
                                .selectable(false),
                            );
                        },
                    );
                    return;
                }

                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                        let mut clicked_track: Option<usize> = None;

                        for (index, track) in self.player.playlist.iter().enumerate() {
                            let selected = self.player.current_track == Some(index);
                            let indicator = if selected {
                                if self.player.is_playing {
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
                                theme.active
                            } else {
                                Color32::TRANSPARENT
                            };

                            let row = Frame::none()
                                .fill(row_fill)
                                .rounding(Rounding::same(theme.radius_md))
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

                                            let title_w =
                                                (ui.available_width() - 76.0).max(80.0);
                                            let text_h = stacked_text_height(
                                                ui, 15.0, 12.5, 2.0,
                                            );
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(title_w, text_h),
                                                Layout::top_down(Align::LEFT),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.y = 2.0;
                                                    ui.add(
                                                        Label::new(
                                                            RichText::new(&track.title)
                                                                .size(15.0)
                                                                .color(theme.text),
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

                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        Label::new(
                                                            RichText::new(format_time(
                                                                track.duration_secs,
                                                            ))
                                                            .size(13.0)
                                                            .color(theme.text_muted),
                                                        )
                                                        .selectable(false),
                                                    );
                                                },
                                            );
                                        },
                                    );
                                });

                            let response = row.response.interact(Sense::click());
                            if response.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            if response.clicked() {
                                clicked_track = Some(index);
                            }
                        }

                        if let Some(index) = clicked_track {
                            self.select_track(index);
                        }
                    });
            });
    }
}

impl eframe::App for MusicApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_audio_events();

        // Порядок важен: нижняя панель занимает всю ширину окна,
        // затем боковая панель и центральная область делят оставшееся место.
        self.bottom_player(ctx);
        self.sidebar(ctx);
        self.central(ctx);

        // Пока трек играет — обновляем позицию и ползунок каждые 100 мс.
        if self.player.is_playing {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

/// Читает метаданные локального аудиофайла через lofty.
fn read_track(path: &Path) -> Track {
    let mut title = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let mut artist = "Неизвестный исполнитель".to_owned();
    let mut duration_secs = 0_u32;
    let mut cover_art = None;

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
            if let Some(picture) = tag.pictures().first() {
                let data = picture.data();
                if !data.is_empty() {
                    cover_art = Some(Arc::from(data));
                }
            }
        }
    }

    Track {
        title,
        artist,
        duration_secs,
        source: TrackSource::Local(path.to_path_buf()),
        cover_art,
    }
}

/// Точная высота двух строк (название + исполнитель) с учётом шрифтов egui.
fn stacked_text_height(ui: &egui::Ui, title_size: f32, artist_size: f32, gap: f32) -> f32 {
    ui.ctx().fonts(|fonts| {
        fonts.row_height(&FontId::proportional(title_size))
            + gap
            + fonts.row_height(&FontId::proportional(artist_size))
    })
}
