//! Metronome engine: sample-accurate clock + synthesized sounds. No I/O: audio.rs feeds it a device.

use serde::{Deserialize, Deserializer, Serialize};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sound {
    Click,
    Wood,
    Drums,
}

impl Sound {
    pub const ALL: [Sound; 3] = [Sound::Click, Sound::Wood, Sound::Drums];
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub bpm: f32,
    /// Beats per bar (time signature n/4).
    pub beats: u32,
    /// Clicks per beat: 1 = 1/4, 2 = 1/8, 4 = 1/16, 3 = 1/8 triplets.
    pub sub: u32,
    pub sound: Sound,
    /// Knob position 0…1; 1 = 0 dB, 0 = muted.
    #[serde(skip)]
    pub volume: f32,
    #[serde(skip)]
    pub playing: bool,
    /// Per-beat level, indexed by beat (only the first `beats` are used).
    #[serde(rename = "accents", deserialize_with = "accents")]
    pub levels: [Level; MAX_BEATS],
}

/// Accents in a file can list just the beats of the bar.
fn accents<'de, D: Deserializer<'de>>(d: D) -> Result<[Level; MAX_BEATS], D::Error> {
    let mut levels = [Level::Normal; MAX_BEATS];
    for (to, from) in levels.iter_mut().zip(Vec::<Level>::deserialize(d)?) {
        *to = from;
    }
    Ok(levels)
}

impl Settings {
    /// Every value inside its range, so a hand-written file can't break the audio.
    pub fn sanitized(self) -> Settings {
        Settings {
            bpm: if self.bpm.is_finite() { self.bpm.clamp(MIN_BPM, MAX_BPM) } else { Self::default().bpm },
            beats: self.beats.clamp(BEATS[0], MAX_BEATS as u32),
            sub: self.sub.clamp(1, 4),
            ..self
        }
    }
}

/// How a beat sounds. Click a beat dot to cycle Accent → Alt → Normal → Mute.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Strong hit: kick / high click. Dot above.
    Accent,
    /// Second sound: snare / low click. Dot below.
    Alt,
    /// Soft hit: hi-hat only / quiet click.
    Normal,
    /// Silent, for gap-click practice.
    Mute,
}

impl Level {
    pub fn next(self) -> Self {
        match self {
            Level::Accent => Level::Alt,
            Level::Alt => Level::Normal,
            Level::Normal => Level::Mute,
            Level::Mute => Level::Accent,
        }
    }
}

pub const MAX_BEATS: usize = 7;

pub const SUBDIVISIONS: [(u32, &str); 4] = [(1, "1/4"), (2, "1/8"), (3, "1/8T"), (4, "1/16")];
pub const BEATS: [u32; 6] = [2, 3, 4, 5, 6, 7];
/// Volume knob range: knob 0…1 maps to −30…0 dB.
pub const MIN_DB: f32 = -30.0;

pub fn volume_db(volume: f32) -> Option<f32> {
    (volume > 0.001).then(|| MIN_DB * (1.0 - volume) + 0.0) // + 0.0: never shows "-0.0"
}

pub const MIN_BPM: f32 = 30.0;
pub const MAX_BPM: f32 = 300.0;

impl Default for Settings {
    fn default() -> Self {
        let mut levels = [Level::Normal; MAX_BEATS];
        levels[0] = Level::Accent;
        Settings { bpm: 90.0, beats: 4, sub: 1, sound: Sound::Click, volume: 1.0, playing: false, levels }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    ClickHi,
    ClickLo,
    WoodHi,
    WoodLo,
    Kick,
    Snare,
    Hat,
    ClickAlt,
    WoodAlt,
}

/// What sounds on grid `step` with `sub` steps per beat, given the levels of each beat.
fn hits(sound: Sound, step: u32, sub: u32, levels: &[Level; MAX_BEATS]) -> Vec<(Hit, f32)> {
    let (beat, pos) = (step / sub, step % sub);
    let on_beat = pos == 0;
    let level = levels[beat as usize % MAX_BEATS];
    let (hi, alt, lo) = match sound {
        Sound::Click => (Hit::ClickHi, Hit::ClickAlt, Hit::ClickLo),
        Sound::Wood => (Hit::WoodHi, Hit::WoodAlt, Hit::WoodLo),
        Sound::Drums => (Hit::Kick, Hit::Snare, Hit::Hat),
    };
    match (sound, level, on_beat) {
        (_, Level::Mute, _) => vec![],
        (Sound::Drums, _, _) => {
            // Hats on the grid (shuffle skips the middle triplet); Accent adds kick, Alt adds snare.
            let mut h = vec![];
            if !(sub == 3 && pos == 1) {
                h.push((Hit::Hat, if on_beat { 0.45 } else { 0.3 }));
            }
            match (on_beat, level) {
                (true, Level::Accent) => h.push((Hit::Kick, 1.0)),
                (true, Level::Alt) => h.push((Hit::Snare, 0.8)),
                _ => {}
            }
            h
        }
        (_, Level::Accent, true) => vec![(hi, 1.0)],
        (_, Level::Alt, true) => vec![(alt, 0.9)],
        (_, Level::Normal, true) => vec![(lo, 0.7)],
        (_, _, false) => vec![(lo, 0.3)],
    }
}

struct Voice {
    hit: usize,
    pos: usize,
    gain: f32,
}

pub struct Engine {
    samples: Vec<Vec<f32>>,
    sample_rate: f32,
    voices: Vec<Voice>,
    /// Samples elapsed in the current grid step.
    t: u64,
    /// Grid step index in the bar.
    step: u32,
    was_playing: bool,
    /// Beat that sounded last, for the UI (0-based).
    pub beat: u32,
}

impl Engine {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate;
        // Order must match `Hit` variants.
        let samples = vec![
            click(sr, 1760.0),
            click(sr, 1320.0),
            wood(sr, 1150.0),
            wood(sr, 820.0),
            kick(sr),
            snare(sr),
            hat(sr),
            click(sr, 880.0),
            wood(sr, 560.0),
        ];
        Engine { samples, sample_rate, voices: Vec::with_capacity(32), t: 0, step: 0, was_playing: false, beat: 0 }
    }

    /// Next mono output sample.
    pub fn next_sample(&mut self, s: &Settings) -> f32 {
        if s.playing {
            if !self.was_playing {
                (self.t, self.step) = (0, 0); // first beat sounds right away
            }
            let sub = s.sub.max(1);
            let step_len = (self.sample_rate * 60.0 / s.bpm.clamp(MIN_BPM, MAX_BPM) / sub as f32) as u64;
            if self.step >= s.beats * sub {
                self.step = 0;
            }
            if self.t == 0 {
                self.beat = self.step / sub;
                for (hit, gain) in hits(s.sound, self.step, sub, &s.levels) {
                    if self.voices.len() < self.voices.capacity() {
                        self.voices.push(Voice { hit: hit as usize, pos: 0, gain });
                    }
                }
            }
            self.t += 1;
            if self.t >= step_len {
                self.t = 0;
                self.step = (self.step + 1) % (s.beats * sub);
            }
        }
        self.was_playing = s.playing;

        let mut out = 0.0;
        for v in &mut self.voices {
            out += self.samples[v.hit][v.pos] * v.gain;
            v.pos += 1;
        }
        let samples = &self.samples;
        self.voices.retain(|v| v.pos < samples[v.hit].len());
        let gain = volume_db(s.volume).map_or(0.0, |db| 10f32.powf(db / 20.0));
        (out * 0.8).tanh() * gain
    }
}

// --- Synthesized sounds (no sample files to ship or license). ---

fn render(sr: f32, secs: f32, f: impl FnMut(f32) -> f32) -> Vec<f32> {
    (0..(sr * secs) as usize).map(|i| i as f32 / sr).map(f).collect()
}

/// Deterministic white noise (tiny LCG, avoids a rand dependency).
fn noise() -> impl FnMut() -> f32 {
    let mut x: u32 = 0x1234_5678;
    move || {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }
}

fn click(sr: f32, hz: f32) -> Vec<f32> {
    render(sr, 0.04, |t| (TAU * hz * t).sin() * (-t / 0.008).exp())
}

fn wood(sr: f32, hz: f32) -> Vec<f32> {
    let mut n = noise();
    render(sr, 0.08, |t| {
        let body = (TAU * hz * t).sin() + 0.35 * (TAU * hz * 2.76 * t).sin();
        0.8 * body * (-t / 0.018).exp() + 0.3 * n() * (-t / 0.002).exp()
    })
}

fn kick(sr: f32) -> Vec<f32> {
    let mut phase = 0.0;
    render(sr, 0.35, |t| {
        let hz = 45.0 + 85.0 * (-t / 0.04).exp(); // pitch drop 130 → 45 Hz
        phase += TAU * hz / sr;
        // Short beater click so the kick is audible on laptop speakers too.
        phase.sin() * (-t / 0.16).exp() + 0.25 * (TAU * 1800.0 * t).sin() * (-t / 0.003).exp()
    })
}

fn snare(sr: f32) -> Vec<f32> {
    let mut n = noise();
    render(sr, 0.2, |t| 0.6 * n() * (-t / 0.05).exp() + 0.5 * (TAU * 185.0 * t).sin() * (-t / 0.06).exp())
}

fn hat(sr: f32) -> Vec<f32> {
    let mut n = noise();
    let mut prev = 0.0;
    render(sr, 0.06, |t| {
        let x = n();
        let hp = x - prev; // first difference ≈ high-pass: keeps it bright
        prev = x;
        0.5 * hp * (-t / 0.012).exp()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[test]
    fn beats_land_on_exact_samples() {
        let mut e = Engine::new(SR);
        let s = Settings { bpm: 120.0, playing: true, ..Default::default() };
        let mut changes = vec![(0, e.beat)];
        let mut last = e.beat;
        for i in 0..(SR as usize * 2) {
            e.next_sample(&s);
            if e.beat != last {
                changes.push((i, e.beat));
                last = e.beat;
            }
        }
        // 120 bpm = one beat every 24 000 samples; beat flag flips on the sample the beat sounds.
        assert_eq!(changes, vec![(0, 0), (24_000, 1), (48_000, 2), (72_000, 3)]);
    }

    fn levels(l: &[Level]) -> [Level; MAX_BEATS] {
        let mut out = [Level::Normal; MAX_BEATS];
        out[..l.len()].copy_from_slice(l);
        out
    }

    #[test]
    fn rock_groove_from_accents() {
        use Level::*;
        let lv = levels(&[Accent, Alt, Accent, Normal]);
        let names = |step| hits(Sound::Drums, step, 2, &lv).into_iter().map(|(h, _)| h).collect::<Vec<_>>();
        assert_eq!(names(0), [Hit::Hat, Hit::Kick]);
        assert_eq!(names(1), [Hit::Hat]);
        assert_eq!(names(2), [Hit::Hat, Hit::Snare]);
        assert_eq!(names(4), [Hit::Hat, Hit::Kick]);
        assert_eq!(names(6), [Hit::Hat]); // normal beat: hats only
    }

    #[test]
    fn shuffle_skips_middle_triplet() {
        let lv = Settings::default().levels;
        assert!(hits(Sound::Drums, 1, 3, &lv).is_empty());
        assert_eq!(hits(Sound::Drums, 2, 3, &lv), [(Hit::Hat, 0.3)]);
    }

    #[test]
    fn levels_pick_the_click() {
        use Level::*;
        let lv = levels(&[Accent, Normal, Mute, Alt]);
        assert_eq!(hits(Sound::Click, 0, 2, &lv), [(Hit::ClickHi, 1.0)]);
        assert_eq!(hits(Sound::Click, 1, 2, &lv), [(Hit::ClickLo, 0.3)]); // soft subdivision
        assert_eq!(hits(Sound::Click, 2, 2, &lv), [(Hit::ClickLo, 0.7)]);
        assert!(hits(Sound::Click, 4, 2, &lv).is_empty()); // muted beat
        assert!(hits(Sound::Click, 5, 2, &lv).is_empty()); // and its subdivisions
        assert_eq!(hits(Sound::Click, 6, 2, &lv), [(Hit::ClickAlt, 0.9)]);
    }

    #[test]
    fn muted_is_silent() {
        let mut e = Engine::new(SR);
        let s = Settings { playing: true, volume: 0.0, ..Default::default() };
        assert!((0..4800).all(|_| e.next_sample(&s) == 0.0));
        assert_eq!(volume_db(1.0), Some(0.0));
    }

    #[test]
    fn stays_in_range() {
        let mut e = Engine::new(SR);
        let s = Settings { bpm: 300.0, sound: Sound::Drums, playing: true, ..Default::default() };
        assert!((0..SR as usize).all(|_| e.next_sample(&s).abs() <= 1.0));
    }
}
