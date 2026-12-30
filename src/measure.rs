//! Measures how an amp behaves from the outside, to compare lowend with recordings of other gear.
//!
//! 1. `cargo test --release write_signal -- --ignored` writes target/measure/signal.wav
//! 2. Render that file through the gear to compare, save the results as target/measure/<name>.wav
//! 3. `cargo test --release compare -- --ignored --nocapture` prints lowend's presets next to them

use crate::amp::{Amp, Settings, Voice, tests::{STARTERS, pluck, write_wav}};
use std::f64::consts::TAU;

const SR: f32 = 48_000.0;
const DIR: &str = "target/measure";
/// Input levels for the compression curve, dBFS peak, at `STEP_HZ`.
const STEPS: [f32; 6] = [-48.0, -36.0, -24.0, -18.0, -12.0, -6.0];
const STEP_HZ: f32 = 110.0;
/// Frequencies for the response curves, played quietly and then at playing level.
const TONES: [f32; 15] =
    [41.0, 62.0, 82.0, 125.0, 180.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0, 8000.0, 10000.0];
const QUIET_DB: f32 = -36.0;
const PLAY_DB: f32 = -12.0;
/// Every tone lasts this long; analysis uses the last part, once compressors have settled.
const TONE_SECS: f32 = 1.5;
const SETTLE_SECS: f32 = 1.0;

/// (Hz, dBFS peak) of every tone, in order.
fn plan() -> Vec<(f32, f32)> {
    let steps = STEPS.map(|db| (STEP_HZ, db));
    let sweep = |level| TONES.map(|hz| (hz, level));
    [&steps[..], &sweep(QUIET_DB), &sweep(PLAY_DB)].concat()
}

/// Silence, a start marker, silence, the tones, then a synthetic bass line to listen to.
fn signal() -> Vec<f32> {
    let tone = |hz: f32, db: f32, secs: f32| {
        let n = (SR * secs) as usize;
        (0..n).map(move |i| {
            let edge = (i.min(n - i) as f32 / 480.0).min(1.0); // 10 ms fades, no clicks
            10f32.powf(db / 20.0) * edge * (TAU * hz as f64 * i as f64 / SR as f64).sin() as f32
        })
    };
    let mut x = vec![0.0; SR as usize / 2];
    x.extend(tone(1000.0, -6.0, 0.1));
    x.extend(vec![0.0; (SR * 0.9) as usize]);
    for (hz, db) in plan() {
        x.extend(tone(hz, db, TONE_SECS));
    }
    x.extend(vec![0.0; SR as usize / 2]);
    x.extend([28, 40, 38, 35, 33, 31, 33, 28].iter().flat_map(|&m| pluck(m, 0.8, 0.4)));
    x
}

/// Amplitude at `hz`, Hann-windowed so the tone needn't fit the window exactly.
fn tone_at(x: &[f32], hz: f32, sr: f32) -> f32 {
    let n = x.len() as f64;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let i = i as f64;
        let v = v as f64 * (1.0 - (TAU * i / n).cos());
        let a = TAU * hz as f64 * i / sr as f64;
        re += v * a.cos();
        im += v * a.sin();
    }
    (2.0 * re.hypot(im) / n) as f32
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-6).log10()
}

struct Report {
    /// Output level per input step.
    steps: Vec<f32>,
    /// Level relative to 250 Hz.
    quiet: Vec<f32>,
    loud: Vec<f32>,
    /// 2nd…8th harmonic of `STEP_HZ` at playing level, relative to the fundamental.
    harmonics: Vec<f32>,
}

fn analyze(x: &[f32], sr: f32) -> Report {
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    let first = x.iter().position(|v| v.abs() > peak * 0.05).expect("the file is silent");
    let part = |i: usize| {
        let from = first + (sr * (1.0 + TONE_SECS * i as f32 + SETTLE_SECS)) as usize;
        let len = (sr * (TONE_SECS - SETTLE_SECS - 0.05)) as usize;
        x.get(from..from + len).expect("the file is shorter than signal.wav: render all of it")
    };
    let level = |i: usize, hz| db(tone_at(part(i), hz, sr));
    let sweep = |start: usize| -> Vec<f32> {
        let raw: Vec<f32> = TONES.iter().enumerate().map(|(k, &hz)| level(start + k, hz)).collect();
        let reference = raw[TONES.iter().position(|&hz| hz == 250.0).unwrap()];
        raw.iter().map(|v| v - reference).collect()
    };
    let play = STEPS.iter().position(|&s| s == PLAY_DB).unwrap();
    Report {
        steps: (0..STEPS.len()).map(|i| level(i, STEP_HZ)).collect(),
        quiet: sweep(STEPS.len()),
        loud: sweep(STEPS.len() + TONES.len()),
        harmonics: (2..=8).map(|h| level(play, STEP_HZ * h as f32) - level(play, STEP_HZ)).collect(),
    }
}

/// First channel of a PCM 16/24/32-bit or 32-bit float WAV, with its sample rate.
fn read_wav(bytes: &[u8]) -> Result<(Vec<f32>, f32), String> {
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut at, mut format) = (12, None);
    while at + 8 <= bytes.len() {
        let (id, len) = (&bytes[at..at + 4], u32_at(at + 4) as usize);
        let body = at + 8;
        let end = body.saturating_add(len).min(bytes.len());
        if id == b"fmt " && end - body >= 16 {
            // 0xFFFE = extensible: the real format code opens the sub-format field.
            let code = if u16_at(body) == 0xFFFE && end - body >= 26 { u16_at(body + 24) } else { u16_at(body) };
            format = Some((code, u16_at(body + 2) as usize, u32_at(body + 4) as f32, u16_at(body + 14)));
        } else if id == b"data" {
            let (code, channels, sr, bits) = format.ok_or("no format before the audio")?;
            let decode: fn(&[u8]) -> f32 = match (code, bits) {
                (1, 16) => |b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
                (1, 24) => |b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2147483648.0,
                (1, 32) => |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0,
                (3, 32) => |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                _ => return Err(format!("unsupported WAV: format {code}, {bits} bit")),
            };
            let frame = channels.max(1) * bits as usize / 8;
            return Ok((bytes[body..end].chunks_exact(frame).map(decode).collect(), sr));
        }
        at = end + len % 2; // chunks are padded to even sizes
    }
    Err("no audio in the file".into())
}

fn through_amp(voice: Voice) -> Vec<f32> {
    let s = Settings { on: true, voice, ..Settings::default() };
    let mut amp = Amp::new(SR);
    signal().into_iter().map(|x| amp.process(x, &s)).collect()
}

#[test]
fn clean_signal_measures_flat() {
    // Shifted and rescaled, as an export from another program would be.
    let mut x = vec![0.0; 777];
    x.extend(signal().iter().map(|v| v * 0.5));
    let r = analyze(&x, SR);
    for (got, want) in r.steps.iter().zip(STEPS) {
        assert!((got - (want - 6.02)).abs() < 0.1, "{got} {want}");
    }
    assert!(r.quiet.iter().chain(&r.loud).all(|v| v.abs() < 0.1), "{:?}", r.quiet);
    assert!(r.harmonics.iter().all(|&h| h < -70.0), "{:?}", r.harmonics);
}

#[test]
fn finds_known_eq_and_distortion() {
    // y = x + 0.5·x² has a 2nd harmonic of 0.25·A, relative to the fundamental.
    let x: Vec<f32> = signal().iter().map(|v| v + 0.5 * v * v).collect();
    let r = analyze(&x, SR);
    let want = db(0.25 * 10f32.powf(PLAY_DB / 20.0));
    assert!((r.harmonics[0] - want).abs() < 0.2, "{} {want}", r.harmonics[0]);
    // One-pole low-pass at 1 kHz: −3 dB there.
    let k = 1.0 - (-TAU as f32 * 1000.0 / SR).exp();
    let mut y = 0.0;
    let low: Vec<f32> = signal().iter().map(|v| { y += k * (v - y); y }).collect();
    let r = analyze(&low, SR);
    assert!((r.quiet[8] + 3.0).abs() < 0.5 && (r.quiet[0]).abs() < 0.5, "{:?}", r.quiet);
}

#[test]
fn reads_common_wav_formats() {
    let wav = |code: u16, bits: u16, data: &[u8]| {
        let mut w = b"RIFF\0\0\0\0WAVEjunk\x01\0\0\0\0\0fmt \x10\0\0\0".to_vec();
        w.extend([code, 2].iter().flat_map(|v| v.to_le_bytes()));
        w.extend(44_100u32.to_le_bytes());
        w.extend([0u8; 6]);
        w.extend(bits.to_le_bytes());
        w.extend(b"data");
        w.extend((data.len() as u32).to_le_bytes());
        w.extend(data);
        w
    };
    let want = Ok((vec![-0.5], 44_100.0));
    assert_eq!(read_wav(&wav(1, 16, &[0, 0xC0, 9, 9])), want);
    assert_eq!(read_wav(&wav(1, 24, &[0, 0, 0xC0, 9, 9, 9])), want);
    assert_eq!(read_wav(&wav(3, 32, &[(-0.5f32).to_le_bytes(), [9; 4]].concat())), want);
    assert!(read_wav(b"hello").is_err());
}

#[test]
#[ignore]
fn write_signal() {
    std::fs::create_dir_all(DIR).unwrap();
    let x = signal();
    write_wav(&format!("{DIR}/signal.wav"), &x);
    println!("{:.0} s", x.len() as f32 / SR);
}

#[test]
#[ignore]
fn compare() {
    let mut all: Vec<(String, Report)> = STARTERS
        .into_iter()
        .map(|(name, voice)| (format!("lw {name}"), analyze(&through_amp(voice), SR)))
        .collect();
    let mut files: Vec<_> = std::fs::read_dir(DIR).into_iter().flatten().flatten().map(|e| e.path()).collect();
    files.sort();
    for f in files.iter().filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) && !f.ends_with("signal.wav")) {
        let name = f.file_stem().unwrap().to_string_lossy().chars().take(10).collect();
        match read_wav(&std::fs::read(f).unwrap()) {
            Ok((x, sr)) => all.push((name, analyze(&x, sr))),
            Err(e) => println!("{}: {e}", f.display()),
        }
    }
    let table = |title: &str, labels: Vec<String>, pick: fn(&Report) -> &Vec<f32>| {
        println!("\n{title}\n{:>9}{}", "", all.iter().map(|(n, _)| format!("{n:>11}")).collect::<String>());
        for (i, l) in labels.iter().enumerate() {
            println!("{l:>9}{}", all.iter().map(|(_, r)| format!("{:>11.1}", pick(r)[i])).collect::<String>());
        }
    };
    let hz = || TONES.iter().map(|h| format!("{h} Hz")).collect();
    table("Output level per input level (compression), dB", STEPS.iter().map(|s| format!("{s} dB")).collect(), |r| &r.steps);
    table("Response, played quietly, dB from 250 Hz", hz(), |r| &r.quiet);
    table("Response, at playing level, dB from 250 Hz", hz(), |r| &r.loud);
    table("Harmonics of 110 Hz, dB from the note", (2..=8).map(|h| format!("x{h}")).collect(), |r| &r.harmonics);
}
