//! Audio devices. The only platform-specific piece: swap this module for Web Audio on wasm.

use crate::link::{Link, Reader};
use crate::{amp, metronome};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Frames per callback we ask for: about 3 ms, short enough to play through.
const BLOCK: u32 = 128;

/// Smallest buffer up to `BLOCK` the device allows, or its default if it doesn't say.
fn stream_config(c: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut config = c.config();
    if let cpal::SupportedBufferSize::Range { min, max } = *c.buffer_size() {
        config.buffer_size = cpal::BufferSize::Fixed(BLOCK.max(min).min(max));
    }
    config
}

// shortcut: f32 only (CoreAudio and WASAPI default), add i16/i32 if a device needs it.
fn require_f32(c: &cpal::SupportedStreamConfig) -> Result<(), String> {
    match c.sample_format() {
        cpal::SampleFormat::F32 => Ok(()),
        f => Err(format!("unsupported sample format {f}")),
    }
}

fn name(device: &cpal::Device) -> String {
    device.description().map_or("?".into(), |d| d.name().to_string())
}

pub struct Mic {
    _stream: cpal::Stream,
    buf: Arc<Mutex<VecDeque<f32>>>,
    /// Feeds the live amp.
    pub link: Arc<Link>,
    pub sample_rate: f32,
    pub name: String,
    len: usize,
}

impl Mic {
    /// Opens the default input device (first channel) and keeps the last `window_len()` samples.
    pub fn open() -> Result<Self, String> {
        let device = cpal::default_host().default_input_device().ok_or("no input device")?;
        let config = device.default_input_config().map_err(|e| e.to_string())?;
        require_f32(&config)?;
        let sample_rate = config.sample_rate() as f32;
        let channels = config.channels() as usize;
        let len = crate::pitch::window_len();
        let buf = Arc::new(Mutex::new(VecDeque::with_capacity(len)));
        let link = Arc::new(Link::new());

        let (writer, live) = (buf.clone(), link.clone());
        let mut pending = VecDeque::with_capacity(len);
        let stream = device
            .build_input_stream(
                stream_config(&config),
                move |data: &[f32], _: &_| {
                    let mono = data.chunks_exact(channels).map(|frame| frame[0]);
                    live.push(mono.clone());
                    // The tuner's copy can wait: never block the audio thread on the UI.
                    pending.extend(mono);
                    let excess = pending.len().saturating_sub(len);
                    pending.drain(..excess);
                    if let Ok(mut b) = writer.try_lock() {
                        let excess = (b.len() + pending.len()).saturating_sub(len);
                        b.drain(..excess);
                        b.extend(pending.drain(..));
                    }
                },
                |e| eprintln!("audio: {e}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Mic { _stream: stream, buf, link, sample_rate, name: name(&device), len })
    }

    /// Latest full analysis window, or `None` until enough audio has arrived.
    pub fn window(&self) -> Option<Vec<f32>> {
        let b = self.buf.lock().unwrap();
        (b.len() == self.len).then(|| b.iter().copied().collect())
    }
}

/// Settings the UI shares with the output callback.
#[derive(Clone, Default)]
pub struct Shared {
    pub metro: Arc<Mutex<metronome::Settings>>,
    pub amp: Arc<Mutex<amp::Settings>>,
    pub beat: Arc<AtomicU32>,
}

/// Metronome + live amp on the default output device.
pub struct Speaker {
    _stream: cpal::Stream,
    pub sample_rate: f32,
    pub name: String,
}

impl Speaker {
    /// `input`: link and sample rate of the live input. The output runs at that rate if it can;
    /// if it can't, `sample_rate` differs from the input's and the amp stays silent.
    pub fn open(shared: Shared, input: Option<(Arc<Link>, f32)>) -> Result<Self, String> {
        let device = cpal::default_host().default_output_device().ok_or("no output device")?;
        let mut config = device.default_output_config().map_err(|e| e.to_string())?;
        require_f32(&config)?;
        // Below 44.1 kHz it's a headset in call mode: don't drag the output down to it.
        if let Some(rate) = input.as_ref().map(|&(_, r)| r as u32).filter(|&r| r >= 44_100 && r != config.sample_rate()) {
            let same = |c: &cpal::SupportedStreamConfigRange| {
                c.channels() == config.channels() && c.sample_format() == cpal::SampleFormat::F32
            };
            let mut ranges = device.supported_output_configs().map_err(|e| e.to_string())?.filter(same);
            if let Some(c) = ranges.find_map(|c| c.try_with_sample_rate(rate)) {
                config = c;
            }
        }
        let sample_rate = config.sample_rate() as f32;
        let link = input.filter(|&(_, r)| r == sample_rate).map(|(l, _)| l);

        let channels = config.channels() as usize;
        let mut engine = metronome::Engine::new(sample_rate);
        let mut amp = amp::Amp::new(sample_rate);
        let mut reader = Reader::default();
        let mut m = *shared.metro.lock().unwrap();
        let mut a = *shared.amp.lock().unwrap();
        let stream = device
            .build_output_stream(
                stream_config(&config),
                move |data: &mut [f32], _: &_| {
                    // try_lock: never block the audio thread; keep last settings if the UI holds it.
                    if let Ok(g) = shared.metro.try_lock() {
                        m = *g;
                    }
                    if let Ok(g) = shared.amp.try_lock() {
                        a = *g;
                    }
                    let live = link.as_deref().filter(|_| !amp.idle(&a));
                    let ready = match (live, link.as_deref()) {
                        (Some(l), _) => reader.begin(l, data.len() / channels),
                        (None, Some(l)) => {
                            reader.skip(l);
                            0
                        }
                        _ => 0,
                    };
                    for (i, frame) in data.chunks_mut(channels).enumerate() {
                        let mut out = engine.next_sample(&m);
                        if let Some(l) = live {
                            out += amp.process(if i < ready { reader.next(l) } else { 0.0 }, &a);
                        }
                        frame.fill(out.clamp(-1.0, 1.0));
                    }
                    shared.beat.store(engine.beat, Ordering::Relaxed);
                },
                |e| eprintln!("audio: {e}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Speaker { _stream: stream, sample_rate, name: name(&device) })
    }
}
