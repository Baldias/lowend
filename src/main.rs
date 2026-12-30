#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window on Windows

mod amp;
mod audio;
mod i18n;
mod link;
#[cfg(test)]
mod measure;
mod metronome;
mod pitch;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, pos2, text::LayoutJob, vec2,
};
use amp::Preset;
use i18n::{Lang, Msg};
use metronome::{BEATS, Level, MAX_BPM, MIN_BPM, SUBDIVISIONS, Settings, Sound};
use pitch::Note;
use std::sync::Arc;
use std::sync::atomic::Ordering;

// Design tokens (see README).
const BG: Color32 = Color32::from_rgb(0x0B, 0x0B, 0x0C);
const SURFACE: Color32 = Color32::from_rgb(0x15, 0x15, 0x17);
const SURFACE_HI: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x21);
const LINE: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2E);
const TEXT: Color32 = Color32::from_rgb(0xF2, 0xF2, 0xEF);
const MUTED: Color32 = Color32::from_rgb(0x6E, 0x6E, 0x74);
const OK: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
const OFF: Color32 = Color32::from_rgb(0xF5, 0xA5, 0x24);

/// Default window size.
const DESIGN: Vec2 = vec2(720.0, 440.0);
/// Content never grows past this; bigger windows just add margin around it.
const MAX_CONTENT: Vec2 = vec2(760.0, 480.0);
/// Largest size of the tuner and metronome panels.
const PANEL: Vec2 = vec2(640.0, 352.0);
const HEADER: f32 = 48.0;
const PAD: f32 = 24.0;

const A4: f32 = 440.0;
const IN_TUNE_CENTS: f32 = 5.0;
/// Standard 4-string tuning as MIDI numbers: E1 A1 D2 G2.
const STRINGS: [i32; 4] = [28, 33, 38, 43];
/// Keep showing the last reading this long after the signal drops (seconds).
const HOLD: f64 = 0.6;
/// Pitch analyses per second; the needle animates at full frame rate in between.
const DETECT_HZ: f64 = 25.0;
/// Needle easing speed (1/s): higher = snappier, lower = smoother.
const NEEDLE_SPEED: f32 = 14.0;

/// Tools that open over the amp when needed.
#[derive(PartialEq, Clone, Copy)]
enum Panel {
    Tuner,
    Metronome,
}

struct Reading {
    hz: f32,
    seen_at: f64,
}

struct App {
    lang: Lang,
    panel: Option<Panel>,
    shared: audio::Shared,
    /// Opened on first use, so the app holds no output stream until it's needed.
    speaker: Option<Result<audio::Speaker, String>>,
    /// Input meter, falls slowly.
    input_level: f32,
    // Tuner
    mic: Result<(audio::Mic, pitch::Detector), String>,
    reading: Option<Reading>,
    /// Needle position actually drawn, eased toward the measured cents every frame.
    needle: f32,
    last_detect: f64,
    // Metronome
    taps: Vec<f64>,
    last_beat: u32,
    pulse_at: f64,
}

impl App {
    fn new() -> Self {
        App {
            lang: Lang::detect(),
            panel: None,
            shared: audio::Shared::default(),
            speaker: None,
            input_level: 0.0,
            mic: Err("not opened yet".into()),
            reading: None,
            needle: 0.0,
            last_detect: 0.0,
            taps: Vec::new(),
            last_beat: 0,
            pulse_at: 0.0,
        }
    }

    fn open_mic(&mut self) {
        self.mic = audio::Mic::open().map(|m| {
            let d = pitch::Detector::new(m.sample_rate);
            (m, d)
        });
    }

    fn open_speaker(&mut self) {
        let input = self.mic.as_ref().ok().map(|(m, _)| (m.link.clone(), m.sample_rate));
        self.speaker = Some(audio::Speaker::open(self.shared.clone(), input));
    }

    /// Why the amp can't play live right now, if it can't.
    fn live_problem(&self) -> Option<Msg> {
        match (&self.mic, &self.speaker) {
            (Err(_), _) => Some(Msg::NoMic),
            (_, Some(Err(_))) => Some(Msg::NoSpeaker),
            (Ok((m, _)), Some(Ok(s))) if m.sample_rate != s.sample_rate => Some(Msg::DeviceMismatch),
            _ => None,
        }
    }

    fn power(&mut self, a: &mut amp::Settings) {
        if !a.on {
            // Reopen both, so an interface plugged in after launch is picked up.
            self.speaker = None;
            self.open_mic();
            self.open_speaker();
        }
        a.on = !a.on && self.live_problem().is_none();
    }

    fn update_reading(&mut self, now: f64) {
        if now - self.last_detect < 1.0 / DETECT_HZ {
            return;
        }
        self.last_detect = now;
        let Ok((mic, detector)) = &mut self.mic else { return };
        if let Some(hz) = mic.window().and_then(|w| detector.detect(&w)) {
            self.reading = Some(match &self.reading {
                // Smooth in log space so the needle doesn't jitter; jump on a new note.
                Some(r) if (1200.0 * (hz / r.hz).log2()).abs() < 50.0 => {
                    Reading { hz: r.hz * (hz / r.hz).powf(0.5), seen_at: now }
                }
                _ => Reading { hz, seen_at: now },
            });
        } else if self.reading.as_ref().is_some_and(|r| now - r.seen_at > HOLD) {
            self.reading = None;
        }
    }

    fn header(&mut self, ui: &Ui, r: Rect) {
        let p = ui.painter();
        let hy = r.top() + 24.0;
        // macOS: the background isn't draggable (knobs need drags), so the header moves the window.
        let bar = Rect::from_min_max(r.min, pos2(r.right(), r.top() + HEADER));
        if ui.interact(bar, ui.scope_id().with("drag"), Sense::drag()).drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        // Tools, centered. Click to open, click again to close.
        let tabs = [(Panel::Tuner, Msg::Tuner), (Panel::Metronome, Msg::Metronome)];
        let playing = self.shared.metro.lock().unwrap().playing;
        let gap = 28.0;
        let widths: Vec<f32> = tabs.iter().map(|&(_, m)| measure(p, self.lang.t(m), mono(11.0), 0.6).x).collect();
        let mut x = r.center().x - (widths.iter().sum::<f32>() + gap) / 2.0;
        for ((tab, msg), w) in tabs.into_iter().zip(widths) {
            let rect = Rect::from_min_size(pos2(x, hy - 10.0), vec2(w, 20.0));
            let resp = ui.interact(rect.expand(6.0), ui.scope_id().with(msg as u8), Sense::click());
            let active = self.panel == Some(tab);
            let color = if active || resp.hovered() { TEXT } else { MUTED };
            text(p, rect.left_center(), Align2::LEFT_CENTER, self.lang.t(msg), mono(11.0), color, 0.6);
            if active || (playing && tab == Panel::Metronome) {
                p.circle_filled(pos2(rect.center().x, hy + 14.0), 2.0, if playing && tab == Panel::Metronome { OK } else { TEXT });
            }
            if resp.clicked() {
                self.panel = if active { None } else { Some(tab) };
            }
            x += w + gap;
        }

        // Language toggle, far right.
        let code = self.lang.code();
        let lr = measure_rect(p, pos2(r.right() - PAD, hy), Align2::RIGHT_CENTER, code, mono(11.0), 0.6);
        let lang = ui.interact(lr.expand(6.0), ui.scope_id().with("lang"), Sense::click());
        text(p, lr.min, Align2::LEFT_TOP, code, mono(11.0), if lang.hovered() { TEXT } else { MUTED }, 0.6);
        if lang.clicked() {
            self.lang = self.lang.next();
        }
        if self.panel == Some(Panel::Tuner) {
            let tuning = format!("{} · A4 {}", self.lang.t(Msg::Standard), A4);
            text(p, pos2(lr.left() - 16.0, hy), Align2::RIGHT_CENTER, &tuning, mono(11.0), MUTED, 0.6);
        }
    }

    fn amp(&mut self, ui: &Ui, r: Rect, dt: f32) {
        let p = ui.painter();
        let mut a = *self.shared.amp.lock().unwrap();
        let lang = self.lang;
        let t = |msg| lang.t(msg);

        // --- Top row: preset, input level, power. ---
        let top_y = r.top() + 30.0;
        let preset = Preset::of(&a);
        let label = t(match preset {
            Some(Preset::Clean) => Msg::Clean,
            Some(Preset::Warm) => Msg::Warm,
            Some(Preset::Mean) => Msg::Mean,
            None => Msg::Custom,
        });
        let pill = Rect::from_min_size(pos2(r.left() + PAD, top_y - 18.0), vec2(180.0, 36.0));
        let step = stepper(ui, pill, "amp-preset", label);
        if step != 0 {
            let i = preset.and_then(|p| Preset::ALL.iter().position(|&q| q == p));
            // From custom knobs, either chevron lands on the first preset.
            a = Preset::ALL[i.map_or(0, |i| cycle(i, Preset::ALL.len(), step))].apply(a);
        }

        let power_c = pos2(r.right() - PAD - 22.0, top_y);
        if round_button(ui, power_c, 16.0, "amp-power").clicked() {
            self.power(&mut a);
        }
        let on = if a.on { OK } else { MUTED };
        let icon = (0..=24).map(|i| (-50.0 + 280.0 * i as f32 / 24.0).to_radians()).map(|g| power_c + 6.5 * vec2(g.cos(), g.sin()));
        p.add(Shape::line(icon.collect(), Stroke::new(1.8, on)));
        p.line_segment([power_c - vec2(0.0, 8.5), power_c - vec2(0.0, 1.5)], Stroke::new(1.8, on));
        let lr = text(p, pos2(power_c.x - 34.0, top_y), Align2::RIGHT_CENTER, t(Msg::Live), mono(11.0), on, 0.6);

        let peak = self.mic.as_ref().map_or(0.0, |(m, _)| m.link.take_peak());
        self.input_level = if a.on { peak.max(self.input_level * (-dt * 5.0).exp()) } else { 0.0 };
        let bar = Rect::from_min_max(pos2(lr.left() - 176.0, top_y - 2.0), pos2(lr.left() - 16.0, top_y + 2.0));
        p.rect_filled(bar, 2.0, LINE);
        // −60…0 dBFS; amber in the last 3 dB, where the interface is about to clip.
        let fill = (1.0 + 20.0 * self.input_level.max(1e-6).log10() / 60.0).clamp(0.0, 1.0);
        let lit = Rect::from_min_size(bar.min, vec2(bar.width() * fill, bar.height()));
        p.rect_filled(lit, 2.0, if fill > 0.95 { OFF } else { OK });

        // --- Knobs: the sound on top, EQ and volume below. ---
        let d = amp::Settings::default();
        let percent = |v: f32| format!("{:.0}%", v * 100.0);
        let eq = |v: f32| format!("{:+.1} dB", amp::eq_db(v));
        let volume = |v: f32| amp::volume_db(v).map_or("OFF".into(), |v| format!("{v:+.1} dB"));
        let col_w = (r.width() - 2.0 * PAD) / 4.0;
        let (big_y, small_y) = (r.top() + r.height() * 0.42, r.top() + r.height() * 0.765);
        type Row<'a> = [(Msg, &'a mut f32, f32, &'a dyn Fn(f32) -> String); 4];
        let sound: Row = [
            (Msg::Drive, &mut a.drive, d.drive, &percent),
            (Msg::Blend, &mut a.blend, d.blend, &percent),
            (Msg::Tone, &mut a.tone, d.tone, &percent),
            (Msg::Comp, &mut a.comp, d.comp, &percent),
        ];
        let output: Row = [
            (Msg::Low, &mut a.low, d.low, &eq),
            (Msg::Mid, &mut a.mid, d.mid, &eq),
            (Msg::High, &mut a.high, d.high, &eq),
            (Msg::Volume, &mut a.volume, d.volume, &volume),
        ];
        for (row, y, size) in [(sound, big_y, 32.0), (output, small_y, 20.0)] {
            for (i, (msg, value, reset, show)) in row.into_iter().enumerate() {
                let c = pos2(r.left() + PAD + col_w * (i as f32 + 0.5), y);
                *value = knob(ui, c, size, *value, reset, &format!("amp-{}", msg as u8));
                text(p, c - vec2(0.0, size + 18.0), Align2::CENTER_CENTER, t(msg), mono(11.0), MUTED, 0.6);
                text(p, c + vec2(0.0, size + 16.0), Align2::CENTER_CENTER, &show(*value), mono(12.0), TEXT, 0.0);
            }
        }

        // --- Status: what's wrong, what's connected, or what to do. ---
        let (status, color) = match (self.live_problem(), &self.mic, &self.speaker) {
            (Some(problem), ..) => (t(problem).into(), OFF),
            (None, Ok((m, _)), Some(Ok(s))) if a.on => (format!("{}  >  {}", m.name, s.name), MUTED),
            _ => (t(Msg::PlugIn).into(), MUTED),
        };
        if self.panel.is_none() {
            text(p, pos2(r.center().x, r.bottom() - 14.0), Align2::CENTER_CENTER, &status, FontId::proportional(13.0), color, 0.0);
        }

        *self.shared.amp.lock().unwrap() = a;
    }

    /// Tuner or metronome in a box over the dimmed amp. Closes with the X, Esc or a click outside.
    fn panel(&mut self, ui: &Ui, panel: Panel, area: Rect, body: Rect, now: f64, dt: f32) {
        // Sits above the amp, so its knobs don't react while a tool is open.
        let outside = ui.interact(area, ui.scope_id().with("scrim"), Sense::click_and_drag());
        ui.painter().rect_filled(area, 0.0, BG.gamma_multiply(0.85));
        let r = Rect::from_center_size(body.center(), body.size().min(PANEL));
        let inside = ui.interact(r, ui.scope_id().with("panel"), Sense::click_and_drag());
        ui.painter().rect(r, 14.0, BG, Stroke::new(1.0, LINE), StrokeKind::Inside);
        match panel {
            Panel::Tuner => self.tuner(ui, r, now, dt),
            Panel::Metronome => self.metronome(ui, r, now),
        }
        let c = pos2(r.right() - 18.0, r.top() + 18.0);
        let close = ui.interact(Rect::from_center_size(c, Vec2::splat(28.0)), ui.scope_id().with("close"), Sense::click());
        let stroke = Stroke::new(1.5, if close.hovered() { TEXT } else { MUTED });
        for d in [vec2(4.5, 4.5), vec2(4.5, -4.5)] {
            ui.painter().line_segment([c - d, c + d], stroke);
        }
        if close.clicked() || (outside.clicked() && !inside.clicked()) || ui.input(|i| i.key_pressed(Key::Escape)) {
            self.panel = None;
        }
    }

    fn tuner(&mut self, ui: &Ui, r: Rect, now: f64, dt: f32) {
        self.update_reading(now);
        let p = ui.painter();
        let cx = r.center().x;

        let note = self.reading.as_ref().map(|rd| (Note::from_hz(rd.hz, A4), rd.hz));
        let in_tune = note.is_some_and(|(n, _)| n.cents.abs() <= IN_TUNE_CENTS);
        let accent = if in_tune { OK } else { OFF };
        if let Some((n, _)) = note {
            self.needle += (n.cents - self.needle) * (1.0 - (-dt * NEEDLE_SPEED).exp());
        }

        // Bottom-up: string keys, meter, then the readout centered in what's left.
        let keys_top = r.bottom() - PAD - 56.0;
        let meter_top = keys_top - 24.0 - 72.0;
        let ry = (r.top() + meter_top) / 2.0;

        let big = FontId::new(128.0, FontFamily::Name("semibold".into()));
        let (label, color) = match note {
            Some((n, _)) => (n.name(), if in_tune { OK } else { TEXT }),
            // Invisible "E" keeps the layout; the idle dot is a shape (no font glyph needed).
            None => ("E", Color32::TRANSPARENT),
        };
        let nr = text(p, pos2(cx, ry - 14.0), Align2::CENTER_CENTER, label, big, color, -4.0);
        if note.is_none() {
            p.circle_filled(pos2(cx, nr.center().y + 8.0), 7.0, LINE);
        }
        let sub = match note {
            Some((n, hz)) => {
                text(p, pos2(nr.right() + 4.0, nr.bottom() - 30.0), Align2::LEFT_BOTTOM, &n.octave().to_string(), mono(22.0), MUTED, 0.0);
                let mut job = LayoutJob::default();
                job.append(&format!("{:+.0} ¢", n.cents), 0.0, fmt(mono(14.0), accent, 0.0));
                job.append(&format!("{hz:.2} Hz"), 16.0, fmt(mono(14.0), MUTED, 0.0));
                job
            }
            None => {
                let msg = if self.mic.is_ok() { Msg::PlayAString } else { Msg::NoMic };
                LayoutJob::simple_singleline(self.lang.t(msg).into(), FontId::proportional(14.0), MUTED)
            }
        };
        let g = p.layout_job(sub);
        p.galley(Align2::CENTER_TOP.anchor_size(pos2(cx, nr.bottom() - 12.0), g.size()).min, g, MUTED);

        let span = (r.width() * 0.4).min(260.0);
        let mr = Rect::from_center_size(pos2(cx, meter_top + 36.0), vec2(span * 2.0 + 24.0, 72.0));
        meter(p, mr, span, note.map(|_| self.needle), accent);

        let (size, gap) = (56.0, 12.0);
        let x0 = cx - (STRINGS.len() as f32 * (size + gap) - gap) / 2.0;
        for (i, &midi) in STRINGS.iter().enumerate() {
            let k = Rect::from_min_size(pos2(x0 + i as f32 * (size + gap), keys_top), Vec2::splat(size));
            let hit = note.is_some_and(|(n, _)| n.midi == midi);
            let (fill, stroke, tc) = match (hit, in_tune) {
                (true, true) => (OK, Stroke::NONE, BG),
                (true, false) => (Color32::TRANSPARENT, Stroke::new(1.5, OFF), TEXT),
                _ => (Color32::TRANSPARENT, Stroke::new(1.5, LINE), MUTED),
            };
            p.rect(k, CornerRadius::same(14), fill, stroke, StrokeKind::Inside);
            text(p, k.center(), Align2::CENTER_CENTER, Note { midi, cents: 0.0 }.name(), medium(18.0), tc, 0.0);
        }
    }

    fn metronome(&mut self, ui: &Ui, r: Rect, now: f64) {
        let p = ui.painter();
        let mut m = *self.shared.metro.lock().unwrap();
        let lang = self.lang;
        let t = |msg| lang.t(msg);

        // --- Top band: volume, time signature, sound, rhythm (Parallax-style columns). ---
        let band_top = r.top() + 8.0;
        let col_w = (r.width() - 2.0 * PAD) / 4.0;
        let col = |i: usize| r.left() + PAD + col_w * (i as f32 + 0.5);
        let label_y = band_top + 10.0;
        for (i, msg) in [Msg::Volume, Msg::TimeSig, Msg::Sound, Msg::Rhythm].into_iter().enumerate() {
            text(p, pos2(col(i), label_y), Align2::CENTER_CENTER, t(msg), mono(11.0), MUTED, 0.6);
        }
        let ctl_y = band_top + 50.0;

        m.volume = knob(ui, pos2(col(0), ctl_y), 22.0, m.volume, 1.0, "volume");
        let db = metronome::volume_db(m.volume).map_or("OFF".into(), |d| format!("{d:.1} dB"));
        text(p, pos2(col(0), ctl_y + 40.0), Align2::CENTER_CENTER, &db, mono(12.0), TEXT, 0.0);

        let pill_w = (col_w - 20.0).min(140.0);
        let pill = |i: usize| Rect::from_center_size(pos2(col(i), ctl_y), vec2(pill_w, 36.0));
        let bi = BEATS.iter().position(|&b| b == m.beats).unwrap_or(2);
        m.beats = BEATS[cycle(bi, BEATS.len(), stepper(ui, pill(1), "beats", &format!("{}/4", m.beats)))];
        let si = Sound::ALL.iter().position(|&s| s == m.sound).unwrap_or(0);
        let sound_name = t(match m.sound {
            Sound::Click => Msg::Click,
            Sound::Wood => Msg::Wood,
            Sound::Drums => Msg::Drums,
        });
        m.sound = Sound::ALL[cycle(si, Sound::ALL.len(), stepper(ui, pill(2), "sound", sound_name))];
        let ri = SUBDIVISIONS.iter().position(|&(s, _)| s == m.sub).unwrap_or(0);
        m.sub = SUBDIVISIONS[cycle(ri, SUBDIVISIONS.len(), stepper(ui, pill(3), "rhythm", SUBDIVISIONS[ri].1))].0;

        let div_y = ctl_y + 66.0;
        p.hline(r.x_range(), div_y, Stroke::new(1.0, LINE));

        // --- Lower band: BPM, TAP, play/stop. ---
        let row_y = div_y + 78.0;
        text(p, pos2(r.left() + PAD + 28.0, row_y - 50.0), Align2::LEFT_CENTER, "BPM", mono(11.0), MUTED, 0.6);
        let up = Rect::from_center_size(pos2(r.left() + PAD + 8.0, row_y - 12.0), vec2(20.0, 18.0));
        let down = Rect::from_center_size(pos2(r.left() + PAD + 8.0, row_y + 12.0), vec2(20.0, 18.0));
        for (rect, dir, id) in [(up, 1.0, "up"), (down, -1.0, "down")] {
            let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
            let c = if resp.hovered() { TEXT } else { MUTED };
            let tip = rect.center() + vec2(0.0, -6.0 * dir);
            let base = rect.center().y + 5.0 * dir;
            p.add(Shape::convex_polygon(vec![tip, pos2(tip.x + 7.0, base), pos2(tip.x - 7.0, base)], c, Stroke::NONE));
            if resp.clicked() {
                m.bpm = (m.bpm.round() + dir).clamp(MIN_BPM, MAX_BPM);
            }
        }
        let big = FontId::new(96.0, FontFamily::Name("semibold".into()));
        let bpm_rect = text(p, pos2(r.left() + PAD + 26.0, row_y), Align2::LEFT_CENTER, &format!("{:.1}", m.bpm), big, TEXT, -3.0);
        // Drag up/down or scroll on the number for fine changes.
        let num = ui.interact(bpm_rect, ui.scope_id().with("bpm"), Sense::drag());
        if num.hovered() || num.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            let d = -num.drag_delta().y * 0.2 + ui.input(|i| i.smooth_scroll_delta.y) * 0.05;
            m.bpm = (m.bpm + d).clamp(MIN_BPM, MAX_BPM);
        }

        let play_c = pos2(r.right() - PAD - 34.0, row_y);
        let tap_c = pos2(play_c.x - 96.0, row_y);
        if round_button(ui, tap_c, 28.0, "tap").clicked() {
            self.tap(&mut m, now);
        }
        text(p, tap_c, Align2::CENTER_CENTER, t(Msg::Tap), medium(15.0), TEXT, 0.4);

        let play = round_button(ui, play_c, 28.0, "play");
        if m.playing {
            p.rect_filled(Rect::from_center_size(play_c, Vec2::splat(16.0)), 2.0, TEXT);
        } else {
            let c = play_c + vec2(2.0, 0.0);
            p.add(Shape::convex_polygon(vec![c + vec2(-7.0, -10.0), c + vec2(10.0, 0.0), c + vec2(-7.0, 10.0)], TEXT, Stroke::NONE));
        }
        let keys = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
        if play.clicked() {
            self.toggle(&mut m, now);
        }
        m.bpm = (m.bpm + if keys.0 { 1.0 } else if keys.1 { -1.0 } else { 0.0 }).clamp(MIN_BPM, MAX_BPM);

        if let Some(Err(_)) = self.speaker {
            text(p, pos2(r.center().x, row_y + 60.0), Align2::CENTER_CENTER, t(Msg::NoSpeaker), FontId::proportional(13.0), OFF, 0.0);
        }

        // --- Beat dots: ring = current beat, dot above = accent, dot below = second sound. Click to cycle. ---
        let beat = self.shared.beat.load(Ordering::Relaxed).min(m.beats - 1);
        if m.playing && beat != self.last_beat {
            (self.last_beat, self.pulse_at) = (beat, now);
        }
        let dots_y = r.bottom() - PAD - 18.0;
        let spacing = ((r.width() - 2.0 * PAD) / m.beats as f32).min(110.0);
        let x0 = r.center().x - spacing * (m.beats as f32 - 1.0) / 2.0;
        for b in 0..m.beats {
            let c = pos2(x0 + spacing * b as f32, dots_y);
            let resp = ui.interact(Rect::from_center_size(c, vec2(40.0, 72.0)), ui.scope_id().with(("dot", b)), Sense::click());
            let level = &mut m.levels[b as usize];
            if resp.clicked() {
                *level = level.next();
            }
            let current = m.playing && b == beat;
            let pulse = if current { 3.0 * (-(now - self.pulse_at) as f32 / 0.08).exp() } else { 0.0 };
            if current {
                p.circle_stroke(c, 16.0, Stroke::new(3.0, MUTED));
            }
            match *level {
                Level::Accent => {
                    p.circle_filled(c - vec2(0.0, 28.0), 3.0, TEXT);
                    p.circle_filled(c, 11.0 + pulse, TEXT);
                }
                Level::Alt => {
                    p.circle_filled(c + vec2(0.0, 28.0), 3.0, TEXT);
                    p.circle_filled(c, 11.0 + pulse, TEXT);
                }
                Level::Normal => {
                    p.circle_filled(c, 11.0 + pulse, if resp.hovered() { TEXT } else { TEXT.gamma_multiply(0.8) });
                }
                Level::Mute => {
                    p.circle_stroke(c, 10.0 + pulse, Stroke::new(1.5, if resp.hovered() { MUTED } else { LINE }));
                }
            }
        }

        *self.shared.metro.lock().unwrap() = m;
    }

    fn toggle(&mut self, m: &mut Settings, now: f64) {
        if !m.playing && self.speaker.is_none() {
            self.open_speaker();
        }
        m.playing = !m.playing && matches!(self.speaker, Some(Ok(_)));
        (self.last_beat, self.pulse_at) = (0, now);
    }

    /// Tap tempo: average of the last few intervals; a pause over 2 s starts over.
    fn tap(&mut self, m: &mut Settings, now: f64) {
        if self.taps.last().is_some_and(|&t| now - t > 2.0) {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > 5 {
            self.taps.remove(0);
        }
        if let [first, .., last] = self.taps[..] {
            let interval = (last - first) / (self.taps.len() - 1) as f64;
            m.bpm = ((60.0 / interval) as f32 * 10.0).round() / 10.0;
            m.bpm = m.bpm.clamp(MIN_BPM, MAX_BPM);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }
}

impl App {
    fn draw(&mut self, ui: &Ui) {
        let (now, dt) = ui.input(|i| (i.time, i.stable_dt));
        // Space plays and stops the metronome from any screen.
        if ui.input(|i| i.key_pressed(Key::Space)) {
            let mut m = *self.shared.metro.lock().unwrap();
            self.toggle(&mut m, now);
            *self.shared.metro.lock().unwrap() = m;
        }
        // macOS HIG: controls keep their size; extra window space is reflowed, not zoomed.
        // Content sits in a centered column with a max size, so fullscreen stays compact.
        let window = ui.max_rect();
        ui.painter().rect_filled(window, 0.0, BG);
        // Header stays pinned to the window top (next to the traffic lights); the body is centered below.
        let cols = Rect::from_center_size(window.center(), vec2(window.width().min(MAX_CONTENT.x), window.height()));
        self.header(ui, Rect::from_min_max(pos2(cols.left(), window.top()), pos2(cols.right(), window.top() + HEADER)));
        let below = Rect::from_min_max(pos2(cols.left(), window.top() + HEADER), pos2(cols.right(), window.bottom()));
        let body = Rect::from_center_size(below.center(), vec2(below.width(), below.height().min(MAX_CONTENT.y - HEADER)));
        self.amp(ui, body, dt);
        if let Some(panel) = self.panel {
            let area = Rect::from_min_max(pos2(window.left(), below.top()), window.max);
            self.panel(ui, panel, area, body, now, dt);
        }
        // Animate only while something moves; otherwise wait for input and use no CPU.
        if self.panel.is_some() || self.shared.amp.lock().unwrap().on {
            ui.ctx().request_repaint();
        }
    }
}

// --- Widgets ---

fn cycle(i: usize, len: usize, step: i32) -> usize {
    (i as i32 + step).rem_euclid(len as i32) as usize
}

/// Value pill with ‹ › chevrons: click the left chevron for previous, anywhere else for next.
fn stepper(ui: &Ui, rect: Rect, id: &str, value: &str) -> i32 {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, 8.0, if resp.hovered() { SURFACE_HI } else { SURFACE });
    text(p, pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER, value, FontId::proportional(15.0), TEXT, 0.0);
    let prev = pos2(rect.right() - 34.0, rect.center().y);
    let next = pos2(rect.right() - 16.0, rect.center().y);
    for (c, dir) in [(prev, -1.0), (next, 1.0)] {
        p.add(Shape::line(vec![c + vec2(-2.5 * dir, -5.0), c + vec2(2.5 * dir, 0.0), c + vec2(-2.5 * dir, 5.0)], Stroke::new(1.5, MUTED)));
    }
    match resp.interact_pointer_pos() {
        Some(pos) if resp.clicked() => if (pos.x - prev.x).abs() < 10.0 { -1 } else { 1 },
        _ => 0,
    }
}

/// Rotary knob, 270° sweep. Drag up/down to turn, double-click to go back to `reset`.
fn knob(ui: &Ui, c: Pos2, r: f32, value: f32, reset: f32, id: &str) -> f32 {
    let resp = ui.interact(Rect::from_center_size(c, Vec2::splat(r * 2.0 + 12.0)), ui.scope_id().with(id), Sense::click_and_drag());
    let mut v = (value - resp.drag_delta().y * 0.006).clamp(0.0, 1.0);
    if resp.double_clicked() {
        v = reset;
    }
    let p = ui.painter();
    let angle = |v: f32| (135.0 + 270.0 * v).to_radians();
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        (0..=40).map(|i| from + (to - from) * i as f32 / 40.0).map(|a| c + (r + 5.0) * vec2(a.cos(), a.sin())).collect()
    };
    p.add(Shape::line(arc(angle(0.0), angle(1.0)), Stroke::new(3.0, LINE)));
    if v > 0.0 {
        p.add(Shape::line(arc(angle(0.0), angle(v)), Stroke::new(3.0, if resp.hovered() || resp.dragged() { TEXT } else { MUTED })));
    }
    p.circle(c, r - 2.0, SURFACE, Stroke::new(1.5, LINE));
    let a = angle(v);
    p.line_segment([c + (r * 0.15) * vec2(a.cos(), a.sin()), c + (r - 6.0) * vec2(a.cos(), a.sin())], Stroke::new(2.5, TEXT));
    v
}

/// Round button with a soft outer ring.
fn round_button(ui: &Ui, c: Pos2, r: f32, id: &str) -> Response {
    let resp = ui.interact(Rect::from_center_size(c, Vec2::splat(r * 2.0 + 12.0)), ui.scope_id().with(id), Sense::click());
    let p = ui.painter();
    p.circle_filled(c, r + 7.0, SURFACE);
    p.circle(c, r, BG, Stroke::new(1.5, if resp.hovered() { MUTED } else { LINE }));
    resp
}

/// Cents meter: ticks every 5 ¢ from −50 to +50, green zone ±5 ¢, needle at `cents`.
fn meter(p: &egui::Painter, r: Rect, span: f32, cents: Option<f32>, accent: Color32) {
    let x = |c: f32| r.center().x + c.clamp(-50.0, 50.0) / 50.0 * span;
    let ticks_y = r.top() + 20.0;
    let zone = Rect::from_x_y_ranges(x(-IN_TUNE_CENTS)..=x(IN_TUNE_CENTS), r.top() + 4.0..=r.top() + 36.0);
    let zone_alpha = if cents.is_some_and(|c| c.abs() <= IN_TUNE_CENTS) { 0.18 } else { 0.08 };
    p.rect_filled(zone, 4.0, OK.gamma_multiply(zone_alpha));
    for k in (-50..=50).step_by(5) {
        let (h, w, c) = match k {
            0 => (32.0, 2.0, TEXT),
            _ if k % 25 == 0 => (20.0, 1.0, LINE),
            _ => (12.0, 1.0, LINE),
        };
        let c = if cents.is_none() { c.gamma_multiply(0.6) } else { c };
        p.rect_filled(Rect::from_center_size(pos2(x(k as f32), ticks_y), vec2(w, h)), 0.0, c);
    }
    if let Some(c) = cents {
        p.rect_filled(Rect::from_center_size(pos2(x(c), ticks_y), vec2(4.0, 44.0)), 2.0, accent);
    }
    for (label, k) in [("-50", -50.0), ("0", 0.0), ("+50", 50.0)] {
        text(p, pos2(x(k), r.bottom() - 4.0), Align2::CENTER_BOTTOM, label, mono(11.0), MUTED, 0.4);
    }
}

// --- Text helpers ---

fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

fn fmt(font_id: FontId, color: Color32, extra_letter_spacing: f32) -> egui::TextFormat {
    egui::TextFormat { font_id, color, extra_letter_spacing, ..Default::default() }
}

fn galley(p: &egui::Painter, s: &str, font: FontId, color: Color32, spacing: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::default();
    job.append(s, 0.0, fmt(font, color, spacing));
    p.layout_job(job)
}

fn measure(p: &egui::Painter, s: &str, font: FontId, spacing: f32) -> Vec2 {
    galley(p, s, font, TEXT, spacing).size()
}

fn measure_rect(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, font: FontId, spacing: f32) -> Rect {
    align.anchor_size(pos, measure(p, s, font, spacing))
}

/// Paints one line of text anchored at `pos`, returns its rect.
fn text(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, font: FontId, color: Color32, spacing: f32) -> Rect {
    let g = galley(p, s, font, color, spacing);
    let rect = align.anchor_size(pos, g.size());
    p.galley(rect.min, g, color);
    rect
}

fn fonts() -> egui::FontDefinitions {
    let mut f = egui::FontDefinitions::default();
    for (name, bytes) in [
        ("regular", include_bytes!("../assets/fonts/Geist-Regular.ttf").as_slice()),
        ("medium", include_bytes!("../assets/fonts/Geist-Medium.ttf").as_slice()),
        ("semibold", include_bytes!("../assets/fonts/Geist-SemiBold.ttf").as_slice()),
        ("mono", include_bytes!("../assets/fonts/GeistMono-Regular.ttf").as_slice()),
    ] {
        f.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
    }
    // Default fonts stay as fallback for glyphs Geist lacks.
    f.families.entry(FontFamily::Proportional).or_default().insert(0, "regular".into());
    f.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    let fallback = f.families[&FontFamily::Proportional].clone();
    for n in ["medium", "semibold"] {
        f.families.insert(FontFamily::Name(n.into()), [vec![n.to_string()], fallback.clone()].concat());
    }
    f
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("lowend")
            .with_inner_size(DESIGN)
            .with_resizable(true)
            .with_min_inner_size([600.0, 380.0])
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        ..Default::default()
    };
    eframe::run_native(
        "lowend",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_fonts(fonts());
            let mut app = App::new();
            app.open_mic();
            Ok(Box::new(app))
        }),
    )
}
