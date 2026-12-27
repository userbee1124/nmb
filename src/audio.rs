use std::f32::consts::PI;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};

/// Количество полос спектр-анализатора (как в cava).
pub const SPECTRUM_BARS: usize = 48;
const SPECTRUM_FFT_SIZE: usize = 2048;
const SPECTRUM_TAP_CAPACITY: usize = 16384;

/// Потокобезопасный статус аудио-движка для фонового вотчера окончания трека.
#[derive(Default)]
pub struct AudioStatus {
    natural_finish_count: AtomicU64,
    natural_finish_seq: AtomicU64,
    playback_seq: AtomicU64,
    /// Последняя известная позиция (f32 bits) — заменяет спам Position-событий.
    position_bits: AtomicU32,
}

/// Потокобезопасный снимок полос спектра для UI.
pub struct SpectrumData {
    bands: Mutex<Vec<f32>>,
}

impl SpectrumData {
    fn new() -> Self {
        Self {
            bands: Mutex::new(vec![0.0; SPECTRUM_BARS]),
        }
    }

    /// Копирует последние значения полос в буфер UI без аллокаций.
    pub fn read_into(&self, out: &mut [f32]) {
        let Ok(bands) = self.bands.lock() else {
            out.fill(0.0);
            return;
        };
        for (slot, value) in out.iter_mut().zip(bands.iter()) {
            *slot = *value;
        }
        if out.len() > bands.len() {
            out[bands.len()..].fill(0.0);
        }
    }

    fn store(&self, values: &[f32]) {
        if let Ok(mut bands) = self.bands.lock() {
            for (dst, src) in bands.iter_mut().zip(values.iter()) {
                *dst = src.clamp(0.0, 1.0);
            }
        }
    }

    fn decay(&self, factor: f32) {
        if let Ok(mut bands) = self.bands.lock() {
            for value in bands.iter_mut() {
                *value *= factor;
                if *value < 0.001 {
                    *value = 0.0;
                }
            }
        }
    }
}

/// Фиксированный кольцевой буфер PCM-сэмплов, заполняемый из аудиопотока.
struct TapBuffer {
    samples: Vec<f32>,
    write: usize,
    filled: usize,
}

impl TapBuffer {
    fn new() -> Self {
        Self {
            samples: vec![0.0; SPECTRUM_TAP_CAPACITY],
            write: 0,
            filled: 0,
        }
    }

    fn clear(&mut self) {
        self.write = 0;
        self.filled = 0;
    }

    fn push_batch(&mut self, batch: &[f32]) {
        let cap = self.samples.len();
        for &sample in batch {
            self.samples[self.write] = sample.clamp(-1.0, 1.0);
            self.write = (self.write + 1) % cap;
            if self.filled < cap {
                self.filled += 1;
            }
        }
    }

    fn read_latest(&self, out: &mut [f32]) -> bool {
        let len = out.len();
        if self.filled < len || self.samples.is_empty() {
            return false;
        }
        let cap = self.samples.len();
        let start = (self.write + cap - len) % cap;
        let first = (cap - start).min(len);
        out[..first].copy_from_slice(&self.samples[start..start + first]);
        if first < len {
            out[first..].copy_from_slice(&self.samples[..len - first]);
        }
        true
    }
}

struct AudioTap {
    buffer: Mutex<TapBuffer>,
    sample_rate: AtomicU32,
    active: AtomicBool,
}

impl AudioTap {
    fn new() -> Self {
        Self {
            buffer: Mutex::new(TapBuffer::new()),
            sample_rate: AtomicU32::new(44_100),
            active: AtomicBool::new(false),
        }
    }

    fn set_sample_rate(&self, sample_rate: u32) {
        if sample_rate > 0 {
            self.sample_rate.store(sample_rate, Ordering::Relaxed);
        }
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed).max(8_000)
    }

    fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn clear(&self) {
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.clear();
        }
    }

    fn push_batch(&self, batch: &[f32]) {
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.push_batch(batch);
        }
    }

    fn read_latest(&self, out: &mut [f32]) -> bool {
        let Ok(buffer) = self.buffer.lock() else {
            return false;
        };
        buffer.read_latest(out)
    }
}

/// Обёртка над `Source`, которая копирует моно-сэмплы в tap без аллокаций на сэмпл.
struct TapSource<R: Source> {
    inner: R,
    tap: Arc<AudioTap>,
    channels: u16,
    channel_index: u16,
    mix_sum: f32,
    batch: [f32; 256],
    batch_len: usize,
}

impl<R: Source> TapSource<R> {
    fn new(inner: R, tap: Arc<AudioTap>) -> Self {
        let channels = inner.channels().max(1);
        tap.set_sample_rate(inner.sample_rate());
        Self {
            inner,
            tap,
            channels,
            channel_index: 0,
            mix_sum: 0.0,
            batch: [0.0; 256],
            batch_len: 0,
        }
    }

    fn push_mono(&mut self, sample: f32) {
        if self.batch_len >= self.batch.len() {
            self.flush();
        }
        self.batch[self.batch_len] = sample;
        self.batch_len += 1;
    }

    fn flush(&mut self) {
        if self.batch_len > 0 {
            self.tap.push_batch(&self.batch[..self.batch_len]);
            self.batch_len = 0;
        }
    }
}

impl<R: Source> Iterator for TapSource<R> {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.inner.next()?;
        if self.channels <= 1 {
            self.push_mono(sample);
        } else {
            self.mix_sum += sample;
            self.channel_index += 1;
            if self.channel_index >= self.channels {
                let mono = self.mix_sum / self.channels as f32;
                self.mix_sum = 0.0;
                self.channel_index = 0;
                self.push_mono(mono);
            }
        }
        Some(sample)
    }
}

impl<R: Source> Drop for TapSource<R> {
    fn drop(&mut self) {
        self.flush();
    }
}

impl<R: Source> Source for TapSource<R> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.flush();
        self.inner.try_seek(pos)
    }
}

fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len().min(im.len());
    if n < 2 || !n.is_power_of_two() {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let angle = -2.0 * PI / len as f32;
        let wlen_re = angle.cos();
        let wlen_im = angle.sin();
        for start in (0..n).step_by(len) {
            let mut wr = 1.0_f32;
            let mut wi = 0.0_f32;
            for k in 0..len / 2 {
                let u_re = re[start + k];
                let u_im = im[start + k];
                let v_re = re[start + k + len / 2] * wr - im[start + k + len / 2] * wi;
                let v_im = re[start + k + len / 2] * wi + im[start + k + len / 2] * wr;
                re[start + k] = u_re + v_re;
                im[start + k] = u_im + v_im;
                re[start + k + len / 2] = u_re - v_re;
                im[start + k + len / 2] = u_im - v_im;
                let next_wr = wr * wlen_re - wi * wlen_im;
                let next_wi = wr * wlen_im + wi * wlen_re;
                wr = next_wr;
                wi = next_wi;
            }
        }
        len <<= 1;
    }
}

fn compute_spectrum_bands(
    samples: &[f32],
    sample_rate: u32,
    window: &[f32],
    re: &mut [f32],
    im: &mut [f32],
    out: &mut [f32],
) {
    let n = SPECTRUM_FFT_SIZE;
    if samples.len() < n || window.len() < n || re.len() < n || im.len() < n {
        return;
    }
    for i in 0..n {
        re[i] = samples[samples.len() - n + i] * window[i];
        im[i] = 0.0;
    }
    fft_in_place(&mut re[..n], &mut im[..n]);

    let sr = sample_rate.max(8_000) as f32;
    let nyquist = sr * 0.5;
    let f_min = 40.0_f32.min(nyquist * 0.5).max(20.0);
    let f_max = 16_000.0_f32.min(nyquist);
    let ratio = (f_max / f_min).max(1.001).powf(1.0 / out.len().max(1) as f32);
    let scale = 4.0 / n as f32;

    for (band, slot) in out.iter_mut().enumerate() {
        let f0 = f_min * ratio.powi(band as i32);
        let f1 = f_min * ratio.powi(band as i32 + 1);
        let mut b0 = ((f0 / sr) * n as f32).floor() as usize;
        let mut b1 = ((f1 / sr) * n as f32).ceil() as usize;
        b0 = b0.clamp(1, n / 2 - 1);
        b1 = b1.clamp(b0 + 1, n / 2);
        let mut sum = 0.0_f32;
        let mut peak = 0.0_f32;
        for k in b0..b1 {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            sum += mag;
            if mag > peak {
                peak = mag;
            }
        }
        let avg = sum / (b1 - b0).max(1) as f32;
        let mag = avg * 0.6 + peak * 0.4;
        let tilt = 1.0 + band as f32 * 0.018;
        let amp = (mag * scale * tilt).max(1e-5);
        let db = 20.0 * amp.log10();
        *slot = ((db + 55.0) / 55.0).clamp(0.0, 1.0);
    }
}

fn run_spectrum_analyzer(tap: Arc<AudioTap>, data: Arc<SpectrumData>) {
    let mut window = vec![0.0_f32; SPECTRUM_FFT_SIZE];
    for (i, value) in window.iter_mut().enumerate() {
        let phase = 2.0 * PI * i as f32 / (SPECTRUM_FFT_SIZE - 1) as f32;
        *value = 0.5 - 0.5 * phase.cos();
    }
    let mut samples = vec![0.0_f32; SPECTRUM_FFT_SIZE];
    let mut re = vec![0.0_f32; SPECTRUM_FFT_SIZE];
    let mut im = vec![0.0_f32; SPECTRUM_FFT_SIZE];
    let mut bands = vec![0.0_f32; SPECTRUM_BARS];

    loop {
        thread::sleep(Duration::from_millis(33));
        if !tap.is_active() {
            data.decay(0.82);
            continue;
        }
        if !tap.read_latest(&mut samples) {
            data.decay(0.9);
            continue;
        }
        compute_spectrum_bands(
            &samples,
            tap.sample_rate(),
            &window,
            &mut re,
            &mut im,
            &mut bands,
        );
        data.store(&bands);
    }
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
    spectrum: Arc<SpectrumData>,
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

    /// Разделяемый снимок полос спектра для Now Playing.
    pub fn spectrum(&self) -> Arc<SpectrumData> {
        Arc::clone(&self.spectrum)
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
    let tap = Arc::new(AudioTap::new());
    let thread_tap = Arc::clone(&tap);
    let spectrum = Arc::new(SpectrumData::new());
    let analyzer_tap = Arc::clone(&tap);
    let analyzer_spectrum = Arc::clone(&spectrum);
    let _ = thread::Builder::new()
        .name("nmb-spectrum".to_owned())
        .spawn(move || run_spectrum_analyzer(analyzer_tap, analyzer_spectrum));

    thread::Builder::new()
        .name("nmb-audio".to_owned())
        .spawn(move || run_engine(command_rx, event_tx, thread_status, thread_tap))
        .expect("не удалось запустить аудио-поток");

    AudioEngine {
        commands: command_tx,
        events: event_rx,
        status,
        spectrum,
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
    tap: Arc<AudioTap>,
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
    fn new(tap: Arc<AudioTap>) -> Self {
        // Аудиовыход может отсутствовать (например, в headless-окружении):
        // поток остаётся живым и отвечает ошибкой на Play.
        let (stream, output_error) = match OutputStreamBuilder::open_default_stream() {
            Ok(stream) => (Some(stream), None),
            Err(err) => (None, Some(err.to_string())),
        };

        Self {
            stream,
            output_error,
            tap,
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
        self.tap.set_active(false);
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
        let source = TapSource::new(decoder, Arc::clone(&self.tap));

        let new_sink = Sink::connect_new(stream.mixer());
        new_sink.set_volume(self.current_volume);
        new_sink.append(source);

        if start_secs > 0.0 {
            let target = Duration::from_secs_f32(start_secs);
            if new_sink.try_seek(target).is_err() {
                // Формат не умеет перемотку — пересоздаём декодер и пропускаем
                // нужное количество сэмплов.
                new_sink.stop();
                new_sink.clear();
                drop(new_sink);

                let decoder = open_decoder(path)?;
                let source = TapSource::new(decoder, Arc::clone(&self.tap));
                let skipped_sink = Sink::connect_new(stream.mixer());
                skipped_sink.set_volume(self.current_volume);
                skipped_sink.append(source.skip_duration(target));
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
        self.tap.clear();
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
                self.tap.set_active(true);
                let _ = events.send(AudioEvent::Position(0.0));
            }
            Err(message) => {
                self.current_path = None;
                self.current_duration = None;
                self.is_paused = true;
                self.tap.set_active(false);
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
        self.tap.set_active(false);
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
            self.tap.set_active(true);
            self.position_anchor = Some(Instant::now());
        } else if self.sink.is_some() {
            report(events, "Трек уже закончился".to_owned());
        }
    }

    fn stop(&mut self) {
        self.stop_sink();
        self.tap.clear();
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
            self.tap.clear();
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
        self.tap.clear();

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
                self.tap.set_active(!self.is_paused);
                let _ = events.send(AudioEvent::Position(target_secs));
            }
            Err(message) => {
                self.sink = None;
                self.position_offset = target_secs;
                self.position_anchor = None;
                self.is_paused = true;
                self.tap.set_active(false);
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
            self.tap.set_active(false);
            self.is_paused = true;
            self.position_offset = position;
        }
    }
}

fn run_engine(
    commands: Receiver<AudioCommand>,
    events: Sender<AudioEvent>,
    status: Arc<AudioStatus>,
    tap: Arc<AudioTap>,
) {
    let mut state = AudioState::new(tap);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_spectrum_detects_sine_tone() {
        let n = SPECTRUM_FFT_SIZE;
        let sample_rate = 48_000_u32;
        let mut samples = vec![0.0_f32; n];
        for (i, sample) in samples.iter_mut().enumerate() {
            let phase = 2.0 * PI * 1_000.0 * i as f32 / sample_rate as f32;
            *sample = phase.sin() * 0.5;
        }
        let mut window = vec![0.0_f32; n];
        for (i, value) in window.iter_mut().enumerate() {
            let phase = 2.0 * PI * i as f32 / (n - 1) as f32;
            *value = 0.5 - 0.5 * phase.cos();
        }
        let mut re = vec![0.0_f32; n];
        let mut im = vec![0.0_f32; n];
        let mut bands = vec![0.0_f32; SPECTRUM_BARS];
        compute_spectrum_bands(
            &samples,
            sample_rate,
            &window,
            &mut re,
            &mut im,
            &mut bands,
        );
        assert!(bands.iter().any(|value| *value > 0.5));
        assert_eq!(bands.len(), SPECTRUM_BARS);
    }

    #[test]
    fn tap_buffer_reads_latest_samples() {
        let mut buffer = TapBuffer::new();
        buffer.push_batch(&[0.1, 0.2, 0.3]);
        let mut full = vec![0.0; SPECTRUM_FFT_SIZE];
        assert!(!buffer.read_latest(&mut full));
        let mut small = [0.0; 2];
        assert!(buffer.read_latest(&mut small));
        assert!((small[0] - 0.2).abs() < 0.001);
        assert!((small[1] - 0.3).abs() < 0.001);
    }
}
