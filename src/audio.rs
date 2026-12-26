use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};

/// Потокобезопасный статус аудио-движка для фонового вотчера окончания трека.
#[derive(Default)]
pub struct AudioStatus {
    natural_finish_count: AtomicU64,
    natural_finish_seq: AtomicU64,
    playback_seq: AtomicU64,
    /// Последняя известная позиция (f32 bits) — заменяет спам Position-событий.
    position_bits: std::sync::atomic::AtomicU32,
}

impl AudioStatus {
    /// Сколько раз трек естественно завершился (без ошибок/ручного стопа).
    pub fn natural_finish_count(&self) -> u64 {
        self.natural_finish_count.load(Ordering::Acquire)
    }

    /// Номер команды воспроизведения, актуальный в момент фиксации окончания.
    pub fn natural_finish_seq(&self) -> u64 {
        self.natural_finish_seq.load(Ordering::Acquire)
    }

    /// Текущий номер обработанной команды воспроизведения.
    pub fn playback_seq(&self) -> u64 {
        self.playback_seq.load(Ordering::Acquire)
    }

    /// Последняя позиция воспроизведения в секундах.
    pub fn latest_position(&self) -> f32 {
        f32::from_bits(self.position_bits.load(Ordering::Relaxed))
    }

    fn store_position(&self, position: f32) {
        self.position_bits
            .store(position.to_bits(), Ordering::Relaxed);
    }
}

/// Команды, которые UI отправляет в поток аудио.
pub enum AudioCommand {
    Play(PathBuf),
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
    /// Перемотка на позицию в секундах.
    Seek(f32),
}

/// События, которые аудио-поток отправляет обратно в UI.
pub enum AudioEvent {
    Position(f32),
    Finished,
    Error(String),
}

/// Дескриптор аудио-движка: отправка команд и приём событий.
pub struct AudioEngine {
    commands: Sender<AudioCommand>,
    events: Receiver<AudioEvent>,
    status: Arc<AudioStatus>,
}

impl AudioEngine {
    /// Отправляет команду в аудио-поток. `false` — поток уже завершён.
    pub fn send(&self, command: AudioCommand) -> bool {
        self.commands.send(command).is_ok()
    }

    /// Забирает одно доступное событие (не блокируясь).
    pub fn poll_event(&self) -> Option<AudioEvent> {
        self.events.try_recv().ok()
    }

    /// Возвращает разделяемый статус для фонового вотчера окончания трека.
    pub fn status(&self) -> Arc<AudioStatus> {
        Arc::clone(&self.status)
    }

    /// Клон канала команд (для фонового автоперехода).
    pub fn command_sender(&self) -> Sender<AudioCommand> {
        self.commands.clone()
    }
}

/// Запускает аудио-движок в отдельном потоке.
pub fn spawn_audio_engine() -> AudioEngine {
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let status = Arc::new(AudioStatus::default());
    let thread_status = Arc::clone(&status);

    thread::Builder::new()
        .name("nmb-audio".to_owned())
        .spawn(move || run_engine(command_rx, event_tx, thread_status))
        .expect("не удалось запустить аудио-поток");

    AudioEngine {
        commands: command_tx,
        events: event_rx,
        status,
    }
}

fn report(events: &Sender<AudioEvent>, message: String) {
    let _ = events.send(AudioEvent::Error(message));
}

/// Ошибка запуска воспроизведения: показываем сообщение и сбрасываем состояние UI.
fn fail_playback(events: &Sender<AudioEvent>, message: String) {
    let _ = events.send(AudioEvent::Error(message));
    let _ = events.send(AudioEvent::Finished);
}

/// Открывает и декодирует файл. Ошибки возвращаются текстом для баннера в UI.
fn open_decoder(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    let file = File::open(path)
        .map_err(|err| format!("Не удалось открыть файл {}: {err}", path.display()))?;

    Decoder::new(BufReader::new(file))
        .map_err(|err| format!("Не удалось декодировать {}: {err}", path.display()))
}

/// Состояние аудио-движка, живущее только в аудио-потоке.
struct AudioState {
    stream: Option<OutputStream>,
    output_error: Option<String>,
    sink: Option<Sink>,
    current_path: Option<PathBuf>,
    current_volume: f32,
    is_paused: bool,
    /// Позиция (в секундах) в момент запуска/возобновления текущего отрезка.
    position_offset: f32,
    /// Момент последнего запуска/возобновления воспроизведения.
    position_anchor: Option<Instant>,
    /// Длительность текущего трека, если декодер её сообщил.
    current_duration: Option<f32>,
}

impl AudioState {
    fn new() -> Self {
        // Аудиовыход может отсутствовать (например, в headless-окружении):
        // поток остаётся живым и отвечает ошибкой на Play.
        let (stream, output_error) = match OutputStreamBuilder::open_default_stream() {
            Ok(stream) => (Some(stream), None),
            Err(err) => (None, Some(err.to_string())),
        };

        Self {
            stream,
            output_error,
            sink: None,
            current_path: None,
            current_volume: 1.0,
            is_paused: true,
            position_offset: 0.0,
            position_anchor: None,
            current_duration: None,
        }
    }

    fn stream_error(&self) -> String {
        format!(
            "Аудиовыход недоступен: {}",
            self.output_error.as_deref().unwrap_or("неизвестная ошибка")
        )
    }

    /// Текущая позиция с учётом паузы и времени с последнего запуска.
    fn current_position(&self) -> f32 {
        let elapsed = self
            .position_anchor
            .map(|anchor| anchor.elapsed().as_secs_f32())
            .unwrap_or(0.0);
        self.position_offset + elapsed
    }

    /// Фиксирует текущую позицию (при паузе/остановке таймер больше не идёт).
    fn freeze_position(&mut self) {
        self.position_offset = self.current_position();
        self.position_anchor = None;
    }

    /// Ограничивает позицию диапазоном `0.0..=duration` (если длительность известна).
    fn clamp_position(&self, position_secs: f32) -> f32 {
        let position_secs = if position_secs.is_finite() {
            position_secs.max(0.0)
        } else {
            0.0
        };
        match self.current_duration {
            Some(duration) if duration > 0.0 => position_secs.min(duration),
            _ => position_secs,
        }
    }

    /// Гарантированно останавливает и удаляет текущий `Sink`,
    /// чтобы старый звук не наложился на новый.
    fn stop_sink(&mut self) {
        if let Some(old_sink) = self.sink.take() {
            old_sink.stop();
            old_sink.clear();
            drop(old_sink);
        }
        self.position_anchor = None;
    }

    /// Создаёт новый `Sink` для файла, начиная с позиции `start_secs`.
    ///
    /// Сначала пробует перемотку на новом (чистом) `Sink`; если формат её не
    /// поддерживает — пересоздаёт декодер и пропускает сэмплы через
    /// `skip_duration`. Возвращает `Sink` и длительность трека (если известна).
    fn make_sink(&self, path: &Path, start_secs: f32) -> Result<(Sink, Option<f32>), String> {
        let stream = self.stream.as_ref().ok_or_else(|| self.stream_error())?;

        let decoder = open_decoder(path)?;
        let duration = decoder.total_duration().map(|d| d.as_secs_f32());

        let new_sink = Sink::connect_new(stream.mixer());
        new_sink.set_volume(self.current_volume);
        new_sink.append(decoder);

        if start_secs > 0.0 {
            let target = Duration::from_secs_f32(start_secs);
            if new_sink.try_seek(target).is_err() {
                // Формат не умеет перемотку — пересоздаём декодер и пропускаем
                // нужное количество сэмплов.
                new_sink.stop();
                new_sink.clear();
                drop(new_sink);

                let decoder = open_decoder(path)?;
                let skipped_sink = Sink::connect_new(stream.mixer());
                skipped_sink.set_volume(self.current_volume);
                skipped_sink.append(decoder.skip_duration(target));
                if self.is_paused {
                    skipped_sink.pause();
                }
                return Ok((skipped_sink, duration));
            }
        }

        if self.is_paused {
            new_sink.pause();
        }
        Ok((new_sink, duration))
    }

    fn play(&mut self, path: PathBuf, events: &Sender<AudioEvent>) {
        self.stop_sink();
        self.current_path = None;
        self.current_duration = None;
        self.position_offset = 0.0;
        self.position_anchor = None;
        self.is_paused = false;

        match self.make_sink(&path, 0.0) {
            Ok((new_sink, duration)) => {
                self.current_path = Some(path);
                self.sink = Some(new_sink);
                self.current_duration = duration;
                self.position_anchor = Some(Instant::now());
                let _ = events.send(AudioEvent::Position(0.0));
            }
            Err(message) => {
                self.current_path = None;
                self.current_duration = None;
                self.is_paused = true;
                fail_playback(events, message);
            }
        }
    }

    fn pause(&mut self, events: &Sender<AudioEvent>) {
        if let Some(sink) = &self.sink {
            sink.pause();
        }
        self.freeze_position();
        self.is_paused = true;
        let _ = events.send(AudioEvent::Position(self.position_offset));
    }

    fn resume(&mut self, events: &Sender<AudioEvent>) {
        let can_resume = self
            .sink
            .as_ref()
            .map(|sink| !sink.empty())
            .unwrap_or(false);

        if can_resume {
            if let Some(sink) = &self.sink {
                sink.play();
            }
            self.is_paused = false;
            self.position_anchor = Some(Instant::now());
        } else if self.sink.is_some() {
            report(events, "Трек уже закончился".to_owned());
        }
    }

    fn stop(&mut self) {
        self.stop_sink();
        self.current_path = None;
        self.current_duration = None;
        self.position_offset = 0.0;
        self.is_paused = true;
    }

    fn set_volume(&mut self, volume: f32) {
        self.current_volume = volume.clamp(0.0, 1.0);
        if let Some(sink) = &self.sink {
            sink.set_volume(self.current_volume);
        }
    }

    /// Перемотка: вперёд пробуем `sink.try_seek`, назад или при ошибке —
    /// пересоздаём `Sink` с нужной позиции (обход бага декодеров rodio
    /// с перемоткой назад).
    fn seek(&mut self, target_secs: f32, events: &Sender<AudioEvent>) {
        let target = self.clamp_position(target_secs);
        let current_pos = self.current_position();
        let mut seeked = false;

        // Вперёд (и только вперёд) можно попробовать штатный try_seek.
        if target >= current_pos {
            if let Some(sink) = &self.sink {
                if sink
                    .try_seek(Duration::from_secs_f32(target))
                    .is_ok()
                {
                    seeked = true;
                }
            }
        }

        if seeked {
            self.position_offset = target;
            self.position_anchor = if self.is_paused {
                None
            } else {
                Some(Instant::now())
            };
            let _ = events.send(AudioEvent::Position(target));
        } else {
            self.reload_at(target, events);
        }
    }

    /// Fallback-перемотка: полностью останавливает старый `Sink` и запускает
    /// новый с позиции `target_secs`, сохраняя громкость и состояние паузы.
    fn reload_at(&mut self, target_secs: f32, events: &Sender<AudioEvent>) {
        let Some(path) = self.current_path.clone() else {
            return;
        };

        // Старый звук должен быть остановлен до старта нового.
        self.stop_sink();

        match self.make_sink(&path, target_secs) {
            Ok((new_sink, duration)) => {
                self.sink = Some(new_sink);
                if duration.is_some() {
                    self.current_duration = duration;
                }
                self.position_offset = target_secs;
                self.position_anchor = if self.is_paused {
                    None
                } else {
                    Some(Instant::now())
                };
                let _ = events.send(AudioEvent::Position(target_secs));
            }
            Err(message) => {
                self.sink = None;
                self.position_offset = target_secs;
                self.position_anchor = None;
                self.is_paused = true;
                fail_playback(events, message);
            }
        }
    }

    /// Периодически отправляет позицию в UI и ловит окончание трека.
    fn tick(&mut self, events: &Sender<AudioEvent>, status: &AudioStatus, playback_seq: u64) {
        if self.sink.is_none() || self.is_paused {
            return;
        }

        let position = self.current_position();
        // Не отправляем Position-событие каждый тик: при скрытом окне очередь
        // событий разрасталась. UI читает последнюю позицию из AudioStatus.
        status.store_position(position);

        let finished = self
            .sink
            .as_ref()
            .map(|sink| sink.empty())
            .unwrap_or(false);

        if finished {
            // Фиксируем естественное окончание для фонового вотчера:
            // seq позволяет отбросить устаревшее окончание, если пользователь
            // уже успел нажать Prev/Next/Stop/Pause.
            status
                .natural_finish_seq
                .store(playback_seq, Ordering::Release);
            status
                .natural_finish_count
                .fetch_add(1, Ordering::AcqRel);
            let _ = events.send(AudioEvent::Finished);
            self.stop_sink();
            self.is_paused = true;
            self.position_offset = position;
        }
    }
}

fn run_engine(
    commands: Receiver<AudioCommand>,
    events: Sender<AudioEvent>,
    status: Arc<AudioStatus>,
) {
    let mut state = AudioState::new();
    let mut playback_seq = 0_u64;

    loop {
        // 1. Обрабатываем все накопившиеся команды.
        while let Ok(command) = commands.try_recv() {
            match command {
                AudioCommand::Play(path) => {
                    playback_seq = playback_seq.wrapping_add(1);
                    status.playback_seq.store(playback_seq, Ordering::Release);
                    state.play(path, &events);
                }
                AudioCommand::Pause => {
                    playback_seq = playback_seq.wrapping_add(1);
                    status.playback_seq.store(playback_seq, Ordering::Release);
                    state.pause(&events);
                }
                AudioCommand::Resume => {
                    playback_seq = playback_seq.wrapping_add(1);
                    status.playback_seq.store(playback_seq, Ordering::Release);
                    state.resume(&events);
                }
                AudioCommand::Stop => {
                    playback_seq = playback_seq.wrapping_add(1);
                    status.playback_seq.store(playback_seq, Ordering::Release);
                    state.stop();
                }
                AudioCommand::SetVolume(volume) => state.set_volume(volume),
                AudioCommand::Seek(position_secs) => {
                    playback_seq = playback_seq.wrapping_add(1);
                    status.playback_seq.store(playback_seq, Ordering::Release);
                    state.seek(position_secs, &events);
                }
            }
        }

        // 2. Периодически сообщаем позицию и ловим окончание трека.
        status.store_position(state.current_position());
        state.tick(&events, &status, playback_seq);

        thread::sleep(Duration::from_millis(100));
    }
}
