//! Bass amp: gate → compressor → clean + distorted paths → 3-band EQ → volume. No I/O: audio.rs feeds it a device.

use std::f32::consts::{FRAC_1_SQRT_2, TAU};

/// Knob positions, all 0…1. EQ knobs are flat at 0.5.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub on: bool,
    pub drive: f32,
    /// Clean/distorted mix: 0 = clean only, 1 = distorted only.
    pub blend: f32,
    /// Brightness of the distorted path.
    pub tone: f32,
    pub comp: f32,
    pub low: f32,
    pub mid: f32,
    pub high: f32,
    pub volume: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Preset {
    Clean,
    Warm,
    Mean,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Clean, Preset::Warm, Preset::Mean];

    /// Sets the sound, keeps power and volume.
    pub fn apply(self, s: Settings) -> Settings {
        let (drive, blend, tone, comp, low, mid, high) = match self {
            Preset::Clean => (0.2, 0.0, 0.5, 0.35, 0.5, 0.5, 0.5),
            Preset::Warm => (0.35, 0.4, 0.35, 0.4, 0.55, 0.55, 0.45),
            Preset::Mean => (0.7, 0.6, 0.6, 0.5, 0.55, 0.6, 0.55),
        };
        Settings { drive, blend, tone, comp, low, mid, high, ..s }
    }

    /// The preset these knobs match, if untouched since it was applied.
    pub fn of(s: &Settings) -> Option<Preset> {
        Self::ALL.into_iter().find(|p| p.apply(*s) == *s)
    }
}

impl Default for Settings {
    fn default() -> Self {
        let zero = Settings { on: false, drive: 0.0, blend: 0.0, tone: 0.0, comp: 0.0, low: 0.0, mid: 0.0, high: 0.0, volume: 0.6 };
        Preset::Clean.apply(zero)
    }
}

/// Volume knob: 0 = off, then −40…+12 dB.
pub fn volume_db(v: f32) -> Option<f32> {
    (v > 0.001).then(|| -40.0 + 52.0 * v)
}

/// EQ knob: ±12 dB, flat in the middle.
pub fn eq_db(v: f32) -> f32 {
    (v - 0.5) * 24.0
}

const MAX_DRIVE_DB: f32 = 45.0;
/// Peak level of a normally played note; loudness compensation is centered on it.
const NOMINAL: f32 = 0.25;
/// Gate opens above this level and closes 6 dB below it. Low enough to keep fingerstyle note tails.
const GATE_OPEN: f32 = 0.0008; // −62 dBFS
const COMP_THRESHOLD_DB: f32 = -26.0;
/// Samples between coefficient updates.
const CONTROL: u32 = 32;
const OVERSAMPLE: usize = 4;

fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// One-pole smoothing factor for a time constant.
fn coef(sr: f32, secs: f32) -> f32 {
    1.0 - (-1.0 / (sr * secs)).exp()
}

/// Filter state this small is silence; zeroing it avoids slow denormal math.
fn flush(x: f32) -> f32 {
    if x.abs() < 1e-20 { 0.0 } else { x }
}

/// Second-order filter, RBJ cookbook coefficients, transposed direct form II.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

enum Shape {
    LowPass,
    LowShelf(f32),
    Peak(f32),
    HighShelf(f32),
}

impl Biquad {
    fn new(shape: Shape, sr: f32, hz: f32, q: f32) -> Self {
        let mut f = Biquad::default();
        f.set(shape, sr, hz, q);
        f
    }

    /// Changes the response, keeps the state so moving a knob doesn't click.
    fn set(&mut self, shape: Shape, sr: f32, hz: f32, q: f32) {
        let (sin, cos) = (TAU * hz / sr).sin_cos();
        let alpha = sin / (2.0 * q);
        let (b, a) = match shape {
            Shape::LowPass => {
                let k = 1.0 - cos;
                ([k / 2.0, k, k / 2.0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
            }
            Shape::Peak(db) => {
                let g = gain(db / 2.0);
                ([1.0 + alpha * g, -2.0 * cos, 1.0 - alpha * g], [1.0 + alpha / g, -2.0 * cos, 1.0 - alpha / g])
            }
            Shape::LowShelf(db) => {
                let g = gain(db / 2.0);
                let (p, m, r) = (g + 1.0, g - 1.0, 2.0 * g.sqrt() * alpha);
                (
                    [g * (p - m * cos + r), 2.0 * g * (m - p * cos), g * (p - m * cos - r)],
                    [p + m * cos + r, -2.0 * (m + p * cos), p + m * cos - r],
                )
            }
            Shape::HighShelf(db) => {
                let g = gain(db / 2.0);
                let (p, m, r) = (g + 1.0, g - 1.0, 2.0 * g.sqrt() * alpha);
                (
                    [g * (p + m * cos + r), -2.0 * g * (m + p * cos), g * (p + m * cos - r)],
                    [p - m * cos + r, 2.0 * (m - p * cos), p - m * cos - r],
                )
            }
        };
        self.b = b.map(|x| x / a[0]);
        self.a = [a[1] / a[0], a[2] / a[0]];
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = flush(self.b[1] * x - self.a[0] * y + self.z[1]);
        self.z[1] = flush(self.b[2] * x - self.a[1] * y);
        y
    }
}

/// First-order high-pass. Never inverts phase, so the distorted path can't cancel the clean one.
#[derive(Default)]
struct HighPass {
    k: f32,
    low: f32,
}

impl HighPass {
    fn new(sr: f32, hz: f32) -> Self {
        HighPass { k: 1.0 - (-TAU * hz / sr).exp(), low: 0.0 }
    }
    fn run(&mut self, x: f32) -> f32 {
        self.low = flush(self.low + self.k * (x - self.low));
        x - self.low
    }
}

pub struct Amp {
    sr: f32,
    /// Knobs after smoothing; what the DSP actually uses.
    s: Settings,
    /// Output gain, eased so power and volume never click.
    level: f32,
    tick: u32,
    gate_env: f32,
    gate_open: bool,
    gate_gain: f32,
    comp_env: f32,
    pre: HighPass,
    up: [Biquad; 2],
    down: [Biquad; 2],
    dc: HighPass,
    tone: Biquad,
    eq: [Biquad; 3],
    drive_gain: f32,
    drive_makeup: f32,
}

impl Amp {
    pub fn new(sr: f32) -> Self {
        // Fourth-order Butterworth (two biquads) above the audible band, at the oversampled rate.
        let anti_alias = [0.541_196, 1.306_563].map(|q| Biquad::new(Shape::LowPass, sr * OVERSAMPLE as f32, sr * 0.4, q));
        let mut amp = Amp {
            sr,
            s: Settings::default(),
            level: 0.0,
            tick: 0,
            gate_env: 0.0,
            gate_open: false,
            gate_gain: 0.0,
            comp_env: 0.0,
            pre: HighPass::new(sr, 120.0),
            up: anti_alias,
            down: anti_alias,
            dc: HighPass::new(sr, 10.0),
            tone: Biquad::default(),
            eq: [Biquad::default(); 3],
            drive_gain: 1.0,
            drive_makeup: 1.0,
        };
        amp.update();
        amp
    }

    /// Off and faded out: `process` would only return silence.
    pub fn idle(&self, s: &Settings) -> bool {
        !s.on && self.level < 1e-4
    }

    fn update(&mut self) {
        let s = self.s;
        self.drive_gain = gain(MAX_DRIVE_DB * s.drive);
        // More drive = more grit at about the same loudness.
        self.drive_makeup = NOMINAL / (NOMINAL * self.drive_gain).tanh();
        self.tone.set(Shape::LowPass, self.sr, 800.0 * 10f32.powf(s.tone), FRAC_1_SQRT_2);
        self.eq[0].set(Shape::LowShelf(eq_db(s.low)), self.sr, 100.0, FRAC_1_SQRT_2);
        self.eq[1].set(Shape::Peak(eq_db(s.mid)), self.sr, 500.0, 0.8);
        self.eq[2].set(Shape::HighShelf(eq_db(s.high)), self.sr, 2500.0, FRAC_1_SQRT_2);
    }

    fn smooth_knobs(&mut self, to: &Settings) {
        let k = coef(self.sr / CONTROL as f32, 0.02);
        let s = &mut self.s;
        for (v, t) in [
            (&mut s.drive, to.drive),
            (&mut s.blend, to.blend),
            (&mut s.tone, to.tone),
            (&mut s.comp, to.comp),
            (&mut s.low, to.low),
            (&mut s.mid, to.mid),
            (&mut s.high, to.high),
        ] {
            *v += k * (t.clamp(0.0, 1.0) - *v);
        }
        self.update();
    }

    fn gate(&mut self, x: f32) -> f32 {
        let a = x.abs();
        self.gate_env = flush(if a > self.gate_env { a } else { self.gate_env - coef(self.sr, 0.05) * self.gate_env });
        self.gate_open = self.gate_env > if self.gate_open { GATE_OPEN / 2.0 } else { GATE_OPEN };
        let (target, secs) = if self.gate_open { (1.0, 0.002) } else { (0.0, 0.15) };
        self.gate_gain = flush(self.gate_gain + coef(self.sr, secs) * (target - self.gate_gain));
        x * self.gate_gain
    }

    fn compress(&mut self, x: f32) -> f32 {
        let a = x.abs();
        let k = coef(self.sr, if a > self.comp_env { 0.006 } else { 0.15 });
        self.comp_env = flush(self.comp_env + k * (a - self.comp_env));
        // One knob: ratio from 1:1 to 6:1, makeup brings a normal note back to its level.
        let slope = 1.0 - 1.0 / (1.0 + 5.0 * self.s.comp);
        let env_db = 20.0 * self.comp_env.max(1e-6).log10();
        let reduction = (env_db - COMP_THRESHOLD_DB).max(0.0) * slope;
        let makeup = (20.0 * NOMINAL.log10() - COMP_THRESHOLD_DB) * slope;
        x * gain(makeup - reduction)
    }

    fn distort(&mut self, x: f32) -> f32 {
        // Lows skip the distortion and rejoin after it, so they stay tight and full at any blend.
        let high = self.pre.run(x);
        let low = x - high;
        let x = high * self.drive_gain;
        let mut out = 0.0;
        for i in 0..OVERSAMPLE {
            let v = if i == 0 { x * OVERSAMPLE as f32 } else { 0.0 };
            let v = self.up.iter_mut().fold(v, |v, f| f.run(v));
            // Off-center tanh: adds even harmonics, warmer than a symmetric clip.
            let v = (v + 0.2).tanh() - 0.2f32.tanh();
            out = self.down.iter_mut().fold(v, |v, f| f.run(v));
        }
        let y = self.dc.run(out) * self.drive_makeup;
        low + self.tone.run(y)
    }

    /// Next mono output sample, always within ±1.
    pub fn process(&mut self, x: f32, to: &Settings) -> f32 {
        if self.tick == 0 {
            self.smooth_knobs(to);
        }
        self.tick = (self.tick + 1) % CONTROL;

        let x = if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 };
        let x = self.gate(x);
        let clean = self.compress(x);
        let dirty = self.distort(clean);
        let mix = clean + self.s.blend * (dirty - clean);
        let y = self.eq.iter_mut().fold(mix, |v, f| f.run(v));

        let target = if to.on { volume_db(to.volume.clamp(0.0, 1.0)).map_or(0.0, gain) } else { 0.0 };
        self.level = flush(self.level + coef(self.sr, 0.02) * (target - self.level));
        limit(y * self.level)
    }
}

/// Transparent up to 0.7, then bends smoothly so it can never exceed ±1.
fn limit(x: f32) -> f32 {
    const KNEE: f32 = 0.7;
    let a = x.abs();
    if a <= KNEE { x } else { (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh()).copysign(x) }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const SR: f32 = 48_000.0;
    /// 0 dB volume.
    const UNITY: f32 = 40.0 / 52.0;

    fn flat() -> Settings {
        Settings { on: true, drive: 0.0, blend: 0.0, tone: 0.5, comp: 0.0, low: 0.5, mid: 0.5, high: 0.5, volume: UNITY }
    }

    fn sine(hz: f32, amp: f32, secs: f32) -> Vec<f32> {
        (0..(SR * secs) as usize).map(|i| amp * (std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64).sin() as f32).collect()
    }

    /// Runs `input` through a fresh amp, returns the settled second half.
    fn run(input: &[f32], s: Settings) -> Vec<f32> {
        let mut amp = Amp::new(SR);
        let out: Vec<f32> = input.iter().map(|&x| amp.process(x, &s)).collect();
        out[out.len() / 2..].to_vec()
    }

    /// Amplitude of the `hz` component. Exact when `x` holds a whole number of cycles.
    fn tone_at(x: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &v) in x.iter().enumerate() {
            let a = std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64;
            re += v as f64 * a.cos();
            im += v as f64 * a.sin();
        }
        (2.0 * re.hypot(im) / x.len() as f64) as f32
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt() as f32
    }

    fn db(x: f32) -> f32 {
        20.0 * x.log10()
    }

    /// Everything that isn't the fundamental, relative to it.
    fn harmonics(x: &[f32], hz: f32) -> f32 {
        let f = tone_at(x, hz);
        (rms(x).powi(2) - f * f / 2.0).max(0.0).sqrt() / (f / 2f32.sqrt())
    }

    #[test]
    fn flat_settings_leave_the_bass_alone() {
        for hz in [41.0, 98.0, 400.0, 3000.0] {
            let out = run(&sine(hz, NOMINAL, 2.0), flat());
            assert!(db(tone_at(&out, hz) / NOMINAL).abs() < 0.1, "{hz} Hz level");
            assert!(harmonics(&out, hz) < 0.005, "{hz} Hz distortion {}", harmonics(&out, hz));
        }
    }

    #[test]
    fn drive_adds_grit_not_volume() {
        let at = |drive| run(&sine(200.0, NOMINAL, 2.0), Settings { drive, blend: 1.0, tone: 1.0, ..flat() });
        let outs = [0.0, 0.25, 0.5, 1.0].map(at);
        let grit = outs.each_ref().map(|o| harmonics(o, 200.0));
        assert!(grit.is_sorted() && grit[3] > 0.3, "{grit:?}");
        let loud = outs.each_ref().map(|o| db(rms(o)));
        for l in loud {
            assert!((l - loud[0]).abs() < 6.0, "{loud:?}");
        }
    }

    #[test]
    fn blend_never_thins_the_lows() {
        for hz in [31.0, 41.0, 55.0] {
            for (drive, blend) in [(0.3, 0.5), (0.7, 0.5), (0.35, 1.0), (0.7, 1.0), (1.0, 1.0)] {
                let out = run(&sine(hz, NOMINAL, 2.0), Settings { drive, blend, ..flat() });
                let change = db(tone_at(&out, hz) / NOMINAL);
                assert!(change > -1.5, "{hz} Hz, drive {drive}, blend {blend}: {change} dB");
            }
        }
    }

    #[test]
    fn full_drive_does_not_alias() {
        // 1100 Hz: high for a bass. Anything off its harmonics is aliasing.
        let out = run(&sine(1100.0, NOMINAL, 2.0), Settings { drive: 1.0, blend: 1.0, tone: 1.0, ..flat() });
        let f = tone_at(&out, 1100.0);
        let worst = (1..150).map(|k| k as f32 * 100.0).filter(|h| h % 1100.0 != 0.0).map(|h| tone_at(&out, h)).fold(0.0, f32::max);
        assert!(db(worst / f) < -50.0, "{} dB", db(worst / f));
    }

    #[test]
    fn compressor_evens_out_notes() {
        let range = |comp| {
            let s = Settings { comp, ..flat() };
            db(rms(&run(&sine(80.0, 0.5, 2.0), s)) / rms(&run(&sine(80.0, 0.06, 2.0), s)))
        };
        let (off, on) = (range(0.0), range(1.0));
        assert!((off - 18.4).abs() < 0.2 && on < 9.0, "{off} → {on}");
        // A normal note keeps its level, and a low E isn't mangled.
        let e = run(&sine(41.0, NOMINAL, 4.0), Settings { comp: 0.5, ..flat() });
        assert!(db(tone_at(&e, 41.0) / NOMINAL).abs() < 4.0);
        assert!(harmonics(&e, 41.0) < 0.05, "{}", harmonics(&e, 41.0));
    }

    #[test]
    fn gate_kills_hiss_keeps_quiet_notes() {
        let hiss = run(&sine(1000.0, 0.0003, 4.0), flat()); // −70 dBFS
        assert!(rms(&hiss) < 1e-6, "{}", rms(&hiss));
        let quiet = run(&sine(80.0, 0.002, 4.0), flat()); // −54 dBFS note tail
        assert!(db(tone_at(&quiet, 80.0) / 0.002).abs() < 0.5);
    }

    #[test]
    fn eq_knobs_move_their_band() {
        let level = |hz, s| db(tone_at(&run(&sine(hz, 0.05, 2.0), s), hz) / 0.05);
        let (low, mid, high) = (Settings { low: 1.0, ..flat() }, Settings { mid: 0.0, ..flat() }, Settings { high: 1.0, ..flat() });
        assert!((level(41.0, low) - 12.0).abs() < 1.0 && level(2000.0, low).abs() < 0.5);
        assert!((level(500.0, mid) + 12.0).abs() < 0.5 && level(41.0, mid).abs() < 0.5);
        assert!((level(8000.0, high) - 12.0).abs() < 1.0 && level(100.0, high).abs() < 0.5);
    }

    #[test]
    fn output_is_always_safe() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            let mut amp = Amp::new(sr);
            let max = Settings { on: true, drive: 1.0, blend: 0.5, tone: 1.0, comp: 1.0, low: 1.0, mid: 1.0, high: 1.0, volume: 1.0 };
            let min = Settings { on: true, drive: 0.0, blend: 0.0, tone: 0.0, comp: 0.0, low: 0.0, mid: 0.0, high: 0.0, volume: 0.0 };
            for i in 0..sr as usize {
                let x = match i % 1000 {
                    0 => f32::NAN,
                    1 => f32::INFINITY,
                    2 => -1e30,
                    n => if n % 100 < 50 { 1.0 } else { -1.0 },
                };
                let y = amp.process(x, if (i / 5000) % 2 == 0 { &max } else { &min });
                assert!(y.abs() <= 1.0, "{y} at {i}");
            }
        }
    }

    #[test]
    fn power_fades_without_clicks() {
        let mut amp = Amp::new(SR);
        let (on, off) = (flat(), Settings { on: false, ..flat() });
        assert!(amp.idle(&off));
        let x = sine(50.0, NOMINAL, 1.0);
        let out: Vec<f32> = x.iter().enumerate().map(|(i, &x)| amp.process(x, if i < 24_120 { &on } else { &off })).collect();
        let jump = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.004, "{jump}");
        assert!(amp.idle(&off));
    }

    #[test]
    fn presets_are_recognized_until_edited() {
        for p in Preset::ALL {
            let s = p.apply(Settings { volume: 0.2, ..Settings::default() });
            assert_eq!((Preset::of(&s), s.volume), (Some(p), 0.2));
            assert_eq!(Preset::of(&Settings { drive: s.drive + 0.01, ..s }), None);
        }
    }

    /// Fake plucked bass line, for listening to the presets with no bass at hand:
    /// `cargo test --release render_demo -- --ignored` writes target/demo/*.wav
    #[test]
    #[ignore]
    fn render_demo() {
        let notes = [28, 28, 40, 38, 35, 33, 31, 33, 28, 28, 43, 40, 38, 35, 33, 31];
        let dry: Vec<f32> = notes.iter().enumerate().flat_map(|(i, &m)| pluck(m, if i % 4 == 0 { 1.0 } else { 0.6 }, 0.35)).collect();
        std::fs::create_dir_all("target/demo").unwrap();
        write_wav("target/demo/0-dry.wav", &dry);
        for (i, p) in Preset::ALL.into_iter().enumerate() {
            let s = p.apply(Settings { on: true, volume: UNITY + 0.08, ..Settings::default() });
            let mut amp = Amp::new(SR);
            let t = std::time::Instant::now();
            let out: Vec<f32> = dry.iter().map(|&x| amp.process(x, &s)).collect();
            let load = t.elapsed().as_secs_f32() / (dry.len() as f32 / SR) * 100.0;
            println!("{p:?}: {load:.2}% of one core, rms {:.1} dB (dry {:.1})", db(rms(&out)), db(rms(&dry)));
            write_wav(&format!("target/demo/{}-{p:?}.wav", i + 1), &out);
        }
    }

    /// Karplus-Strong string.
    pub fn pluck(midi: i32, force: f32, secs: f32) -> Vec<f32> {
        let period = (SR / (440.0 * 2f32.powf((midi - 69) as f32 / 12.0))) as usize;
        let at = period / 6; // pluck point near the bridge pickup
        let mut string: Vec<f32> = (0..period)
            .map(|i| if i < at { i as f32 / at as f32 } else { 1.0 - (i - at) as f32 / (period - at) as f32 } - 0.5)
            .collect();
        (0..(SR * secs) as usize)
            .map(|i| {
                let (a, b) = (string[i % period], string[(i + 1) % period]);
                string[i % period] = 0.998 * (0.7 * a + 0.3 * b);
                0.6 * force * (a - 0.5 * string[(i + at) % period]) * ((secs - i as f32 / SR) / 0.01).min(1.0)
            })
            .collect()
    }

    pub fn write_wav(path: &str, x: &[f32]) {
        let len = x.len() as u32 * 2;
        let mut w = Vec::new();
        w.extend(b"RIFF");
        w.extend((36 + len).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
        w.extend((SR as u32).to_le_bytes());
        w.extend((SR as u32 * 2).to_le_bytes());
        w.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
        w.extend(b"data");
        w.extend(len.to_le_bytes());
        w.extend(x.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
        std::fs::write(path, w).unwrap();
    }
}
