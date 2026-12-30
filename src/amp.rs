//! Bass amp: gate → compressor → clean + distorted paths → 4-band EQ → volume. No I/O: audio.rs feeds it a device.

use serde::{Deserialize, Serialize};
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

/// Everything that shapes the sound: what a preset stores.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Voice {
    // 0…1
    pub drive: f32,
    /// Clean/distorted mix: 0 = clean only, 1 = distorted only.
    pub blend: f32,
    /// Brightness of the distorted path.
    pub tone: f32,
    pub comp: f32,
    /// How much low end goes into the distortion: 0 = tight, 1 = fat.
    pub grunt: f32,
    /// How much treble goes into the distortion: 0 = smooth, 0.5 = flat, 1 = biting.
    pub attack: f32,
    // EQ gains in dB, ±EQ_DB
    pub low: f32,
    pub low_mid: f32,
    pub high_mid: f32,
    pub high: f32,
    // Mid band centers, Hz
    pub low_mid_hz: f32,
    pub high_mid_hz: f32,
}

pub const EQ_DB: f32 = 12.0;
pub const LOW_HZ: f32 = 100.0;
pub const HIGH_HZ: f32 = 4000.0;
/// The mid bands sweep over everything the switches on common bass preamps reach (about 200 Hz to 3 kHz).
pub const LOW_MID_HZ: [f32; 2] = [150.0, 1000.0];
pub const HIGH_MID_HZ: [f32; 2] = [600.0, 3500.0];

impl Voice {
    pub const CLEAN: Voice = Voice {
        drive: 0.2,
        blend: 0.0,
        tone: 0.5,
        comp: 0.35,
        grunt: 0.5,
        attack: 0.5,
        low: 0.0,
        low_mid: 0.0,
        high_mid: 0.0,
        high: 0.0,
        low_mid_hz: 400.0,
        high_mid_hz: 1500.0,
    };
    pub const WARM: Voice =
        Voice { drive: 0.35, blend: 0.4, tone: 0.35, comp: 0.4, attack: 0.4, low: 1.0, low_mid: 1.0, high: -1.5, ..Self::CLEAN };
    pub const MEAN: Voice =
        Voice { drive: 0.7, blend: 0.6, tone: 0.6, comp: 0.5, attack: 0.6, low: 1.0, high_mid: 2.5, high: 1.0, ..Self::CLEAN };

    /// Every value inside its range, so a hand-written file can't break the audio.
    pub fn sanitized(self) -> Voice {
        let fix = |v: f32, d: f32, [lo, hi]: [f32; 2]| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let (d, unit, eq) = (Self::CLEAN, [0.0, 1.0], [-EQ_DB, EQ_DB]);
        Voice {
            drive: fix(self.drive, d.drive, unit),
            blend: fix(self.blend, d.blend, unit),
            tone: fix(self.tone, d.tone, unit),
            comp: fix(self.comp, d.comp, unit),
            grunt: fix(self.grunt, d.grunt, unit),
            attack: fix(self.attack, d.attack, unit),
            low: fix(self.low, d.low, eq),
            low_mid: fix(self.low_mid, d.low_mid, eq),
            high_mid: fix(self.high_mid, d.high_mid, eq),
            high: fix(self.high, d.high, eq),
            low_mid_hz: fix(self.low_mid_hz, d.low_mid_hz, LOW_MID_HZ),
            high_mid_hz: fix(self.high_mid_hz, d.high_mid_hz, HIGH_MID_HZ),
        }
    }

    fn eq(&self, sr: f32) -> [Biquad; 4] {
        [
            Biquad::new(Shape::LowShelf(self.low), sr, LOW_HZ, FRAC_1_SQRT_2),
            Biquad::new(Shape::Peak(self.low_mid), sr, self.low_mid_hz, 0.9),
            Biquad::new(Shape::Peak(self.high_mid), sr, self.high_mid_hz, 0.9),
            Biquad::new(Shape::HighShelf(self.high), sr, HIGH_HZ, FRAC_1_SQRT_2),
        ]
    }

    /// EQ response in dB at each frequency, for drawing the curve.
    pub fn eq_curve(&self, hz: impl Iterator<Item = f32>) -> Vec<f32> {
        const SR: f32 = 48_000.0;
        let bands = self.eq(SR);
        hz.map(|f| bands.iter().map(|b| b.response_db(f, SR)).sum()).collect()
    }
}

impl Default for Voice {
    fn default() -> Self {
        Self::CLEAN
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub on: bool,
    /// Knob position 0…1.
    pub volume: f32,
    pub voice: Voice,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { on: false, volume: 0.6, voice: Voice::CLEAN }
    }
}

/// Volume knob: 0 = off, then −40…+12 dB.
pub fn volume_db(v: f32) -> Option<f32> {
    (v > 0.001).then(|| -40.0 + 52.0 * v)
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
    /// Takes over another filter's response, keeps the state so moving a knob doesn't click.
    fn retune(&mut self, to: Biquad) {
        (self.b, self.a) = (to.b, to.a);
    }

    fn response_db(&self, hz: f32, sr: f32) -> f32 {
        let w = TAU * hz / sr;
        let size = |c: [f32; 3]| {
            let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
            let im = c[1] * w.sin() + c[2] * (2.0 * w).sin();
            re.hypot(im)
        };
        20.0 * (size(self.b) / size([1.0, self.a[0], self.a[1]])).log10()
    }

    fn new(shape: Shape, sr: f32, hz: f32, q: f32) -> Self {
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
        Biquad { b: b.map(|x| x / a[0]), a: [a[1] / a[0], a[2] / a[0]], z: [0.0; 2] }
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
        let mut f = HighPass::default();
        f.set(sr, hz);
        f
    }
    fn set(&mut self, sr: f32, hz: f32) {
        self.k = 1.0 - (-TAU * hz / sr).exp();
    }
    fn run(&mut self, x: f32) -> f32 {
        self.low = flush(self.low + self.k * (x - self.low));
        x - self.low
    }
}

pub struct Amp {
    sr: f32,
    /// Knobs after smoothing; what the DSP actually uses.
    v: Voice,
    /// Output gain, eased so power and volume never click.
    level: f32,
    tick: u32,
    gate_env: f32,
    gate_open: bool,
    gate_gain: f32,
    comp_env: f32,
    pre: HighPass,
    attack: Biquad,
    up: [Biquad; 2],
    down: [Biquad; 2],
    dc: HighPass,
    tone: Biquad,
    eq: [Biquad; 4],
    drive_gain: f32,
    drive_makeup: f32,
}

impl Amp {
    pub fn new(sr: f32) -> Self {
        // Fourth-order Butterworth (two biquads) above the audible band, at the oversampled rate.
        let anti_alias = [0.541_196, 1.306_563].map(|q| Biquad::new(Shape::LowPass, sr * OVERSAMPLE as f32, sr * 0.4, q));
        let mut amp = Amp {
            sr,
            v: Voice::CLEAN,
            level: 0.0,
            tick: 0,
            gate_env: 0.0,
            gate_open: false,
            gate_gain: 0.0,
            comp_env: 0.0,
            pre: HighPass::default(),
            attack: Biquad::default(),
            up: anti_alias,
            down: anti_alias,
            dc: HighPass::new(sr, 10.0),
            tone: Biquad::default(),
            eq: [Biquad::default(); 4],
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
        let v = self.v;
        self.pre.set(self.sr, 400.0 * 0.1f32.powf(v.grunt));
        self.attack.retune(Biquad::new(Shape::HighShelf((v.attack - 0.5) * 24.0), self.sr, 1500.0, FRAC_1_SQRT_2));
        self.drive_gain = gain(MAX_DRIVE_DB * v.drive);
        // More drive = more grit at about the same loudness.
        self.drive_makeup = NOMINAL / (NOMINAL * self.drive_gain).tanh();
        self.tone.retune(Biquad::new(Shape::LowPass, self.sr, 800.0 * 10f32.powf(v.tone), FRAC_1_SQRT_2));
        for (band, new) in self.eq.iter_mut().zip(v.eq(self.sr)) {
            band.retune(new);
        }
    }

    fn smooth_knobs(&mut self, to: Voice) {
        let k = coef(self.sr / CONTROL as f32, 0.02);
        let v = &mut self.v;
        for (v, t) in [
            (&mut v.drive, to.drive),
            (&mut v.blend, to.blend),
            (&mut v.tone, to.tone),
            (&mut v.comp, to.comp),
            (&mut v.grunt, to.grunt),
            (&mut v.attack, to.attack),
            (&mut v.low, to.low),
            (&mut v.low_mid, to.low_mid),
            (&mut v.high_mid, to.high_mid),
            (&mut v.high, to.high),
            (&mut v.low_mid_hz, to.low_mid_hz),
            (&mut v.high_mid_hz, to.high_mid_hz),
        ] {
            *v += k * (t - *v);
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
        let slope = 1.0 - 1.0 / (1.0 + 5.0 * self.v.comp);
        let env_db = 20.0 * self.comp_env.max(1e-6).log10();
        let reduction = (env_db - COMP_THRESHOLD_DB).max(0.0) * slope;
        let makeup = (20.0 * NOMINAL.log10() - COMP_THRESHOLD_DB) * slope;
        x * gain(makeup - reduction)
    }

    fn distort(&mut self, x: f32) -> f32 {
        // Lows skip the distortion and rejoin after it, so they stay tight and full at any blend.
        let high = self.pre.run(x);
        let low = x - high;
        let x = self.attack.run(high) * self.drive_gain;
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
            self.smooth_knobs(to.voice.sanitized());
        }
        self.tick = (self.tick + 1) % CONTROL;

        let x = if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 };
        let x = self.gate(x);
        let clean = self.compress(x);
        let dirty = self.distort(clean);
        let mix = clean + self.v.blend * (dirty - clean);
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

    pub const STARTERS: [(&str, Voice); 3] = [("Clean", Voice::CLEAN), ("Warm", Voice::WARM), ("Mean", Voice::MEAN)];

    const FLAT: Voice = Voice { drive: 0.0, comp: 0.0, ..Voice::CLEAN };

    fn on(voice: Voice) -> Settings {
        Settings { on: true, volume: UNITY, voice }
    }

    fn sine(hz: f32, amp: f32, secs: f32) -> Vec<f32> {
        (0..(SR * secs) as usize).map(|i| amp * (std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64).sin() as f32).collect()
    }

    /// Runs `input` through a fresh amp, returns the settled second half.
    fn run(input: &[f32], voice: Voice) -> Vec<f32> {
        let s = on(voice);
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
            let out = run(&sine(hz, NOMINAL, 2.0), FLAT);
            assert!(db(tone_at(&out, hz) / NOMINAL).abs() < 0.1, "{hz} Hz level");
            assert!(harmonics(&out, hz) < 0.005, "{hz} Hz distortion {}", harmonics(&out, hz));
        }
    }

    #[test]
    fn drive_adds_grit_not_volume() {
        let at = |drive| run(&sine(200.0, NOMINAL, 2.0), Voice { drive, blend: 1.0, tone: 1.0, ..FLAT });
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
                let out = run(&sine(hz, NOMINAL, 2.0), Voice { drive, blend, ..FLAT });
                let change = db(tone_at(&out, hz) / NOMINAL);
                assert!(change > -1.5, "{hz} Hz, drive {drive}, blend {blend}: {change} dB");
            }
        }
    }

    #[test]
    fn full_drive_does_not_alias() {
        // 1100 Hz: high for a bass. Anything off its harmonics is aliasing.
        let out = run(&sine(1100.0, NOMINAL, 2.0), Voice { drive: 1.0, blend: 1.0, tone: 1.0, ..FLAT });
        let f = tone_at(&out, 1100.0);
        let worst = (1..150).map(|k| k as f32 * 100.0).filter(|h| h % 1100.0 != 0.0).map(|h| tone_at(&out, h)).fold(0.0, f32::max);
        assert!(db(worst / f) < -50.0, "{} dB", db(worst / f));
    }

    #[test]
    fn compressor_evens_out_notes() {
        let range = |comp| {
            let s = Voice { comp, ..FLAT };
            db(rms(&run(&sine(80.0, 0.5, 2.0), s)) / rms(&run(&sine(80.0, 0.06, 2.0), s)))
        };
        let (off, on) = (range(0.0), range(1.0));
        assert!((off - 18.4).abs() < 0.2 && on < 9.0, "{off} → {on}");
        // A normal note keeps its level, and a low E isn't mangled.
        let e = run(&sine(41.0, NOMINAL, 4.0), Voice { comp: 0.5, ..FLAT });
        assert!(db(tone_at(&e, 41.0) / NOMINAL).abs() < 4.0);
        assert!(harmonics(&e, 41.0) < 0.05, "{}", harmonics(&e, 41.0));
    }

    #[test]
    fn gate_kills_hiss_keeps_quiet_notes() {
        let hiss = run(&sine(1000.0, 0.0003, 4.0), FLAT); // −70 dBFS
        assert!(rms(&hiss) < 1e-6, "{}", rms(&hiss));
        let quiet = run(&sine(80.0, 0.002, 4.0), FLAT); // −54 dBFS note tail
        assert!(db(tone_at(&quiet, 80.0) / 0.002).abs() < 0.5);
    }

    #[test]
    fn eq_matches_the_curve_on_screen() {
        for v in [
            Voice { low: 12.0, ..FLAT },
            Voice { low_mid: -12.0, low_mid_hz: 250.0, ..FLAT },
            Voice { high_mid: 9.0, high_mid_hz: 3000.0, ..FLAT },
            Voice { low: -6.0, low_mid: 5.0, high_mid: -4.0, high: 8.0, ..FLAT },
        ] {
            let hz = [41.0, 100.0, 250.0, 800.0, 3000.0, 8000.0];
            for (f, want) in hz.into_iter().zip(v.eq_curve(hz.into_iter())) {
                let got = db(tone_at(&run(&sine(f, 0.05, 2.0), v), f) / 0.05);
                assert!((got - want).abs() < 0.2, "{f} Hz: {got}, curve says {want}");
            }
        }
        let boosted = Voice { low_mid: -12.0, low_mid_hz: 250.0, ..FLAT }.eq_curve([250.0].into_iter());
        assert!((boosted[0] + 12.0).abs() < 0.1);
    }

    #[test]
    fn grunt_and_attack_pick_what_gets_distorted() {
        let grit = |hz, v| harmonics(&run(&sine(hz, NOMINAL, 2.0), Voice { drive: 0.4, blend: 1.0, tone: 1.0, ..v }), hz);
        let low = [0.0, 0.5, 1.0].map(|grunt| grit(55.0, Voice { grunt, ..FLAT }));
        assert!(low[0] * 1.5 < low[1] && low[1] * 1.5 < low[2], "{low:?}");
        let high = [0.0, 0.5, 1.0].map(|attack| grit(2500.0, Voice { attack, ..FLAT }));
        assert!(high[0] * 1.5 < high[1] && high[1] < high[2], "{high:?}");
    }

    #[test]
    fn broken_values_are_repaired() {
        let bad = Voice { drive: f32::NAN, blend: 7.0, low: -99.0, low_mid_hz: 0.0, high_mid_hz: 1e9, ..FLAT }.sanitized();
        assert_eq!((bad.drive, bad.blend, bad.low), (Voice::CLEAN.drive, 1.0, -EQ_DB));
        assert_eq!((bad.low_mid_hz, bad.high_mid_hz), (LOW_MID_HZ[0], HIGH_MID_HZ[1]));
    }

    #[test]
    fn output_is_always_safe() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            let mut amp = Amp::new(sr);
            let max = Settings {
                volume: 1.0,
                ..on(Voice { drive: 1.0, blend: 0.5, tone: 1.0, comp: 1.0, grunt: 1.0, attack: 1.0, low: 12.0, low_mid: 12.0, high_mid: 12.0, high: 12.0, low_mid_hz: 1000.0, high_mid_hz: 600.0 })
            };
            let min = Settings {
                volume: 0.0,
                ..on(Voice { drive: 0.0, blend: 0.0, tone: 0.0, comp: 0.0, grunt: 0.0, attack: 0.0, low: -12.0, low_mid: -12.0, high_mid: -12.0, high: -12.0, low_mid_hz: 150.0, high_mid_hz: 3500.0 })
            };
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
        let (on, off) = (on(FLAT), Settings { on: false, ..on(FLAT) });
        assert!(amp.idle(&off));
        let x = sine(50.0, NOMINAL, 1.0);
        let out: Vec<f32> = x.iter().enumerate().map(|(i, &x)| amp.process(x, if i < 24_120 { &on } else { &off })).collect();
        let jump = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.004, "{jump}");
        assert!(amp.idle(&off));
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
        let songs = crate::presets::Saved::default().presets;
        let all = STARTERS.map(|(n, v)| (n.to_string(), v)).into_iter().chain(songs.into_iter().map(|p| (p.name, p.amp)));
        for (i, (name, voice)) in all.enumerate() {
            let s = Settings { on: true, volume: UNITY + 0.08, voice };
            let mut amp = Amp::new(SR);
            let t = std::time::Instant::now();
            let out: Vec<f32> = dry.iter().map(|&x| amp.process(x, &s)).collect();
            let load = t.elapsed().as_secs_f32() / (dry.len() as f32 / SR) * 100.0;
            println!("{name}: {load:.2}% of one core, rms {:.1} dB (dry {:.1})", db(rms(&out)), db(rms(&dry)));
            write_wav(&format!("target/demo/{}-{name}.wav", i + 1), &out);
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
