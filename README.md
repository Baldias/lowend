# lowend

A tiny, minimal bass practice app: a live **amp**, with a **tuner** and a **metronome** one click away.

- **Amp**: gate, compressor, drive with clean blend, 4-band EQ with sweepable mids. *Grunt* and *Attack* choose how much low end and treble go into the distortion.
- **Presets**: save your own by name, with the song's tempo and time signature. Import and export as JSON.
- **Tuner**: big readable note, built to glance at while you play.
- **Metronome**: click, woodblock or drum kit, up to 7/4, accents per beat. `Space` starts and stops it from any screen.
- Standard 4-string tuning (E A D G), A4 = 440 Hz. 5-string / drop tunings later.

## Targets

| Target | Status |
|---|---|
| macOS desktop | first |
| Web app / PWA | planned |
| Windows desktop | planned |

## Run

```sh
cargo run --release          # dev
./scripts/bundle-macos.sh    # builds target/lowend.app (needed for mic permission)
cargo test
```

## Playing live

1. Plug the bass into **input 1** of an audio interface and wired headphones into the same interface.
2. Make the interface the default input *and* output in the system sound settings.
3. Turn **LIVE** on. It starts off, because a laptop mic next to its speakers would howl.

Bluetooth headphones are too slow to play through. On Windows audio goes through WASAPI; ASIO (lower delay) is not wired up yet.

No bass at hand? `cargo test --release render_demo -- --ignored` renders a synthesized bass line through each preset into `target/demo/`.

To compare the amp with other gear from the outside (response, compression, harmonics), see the steps at the top of `src/measure.rs`.

## Presets

Click the preset name to open the list. Import a file with the button, or drop it on the window. An import never replaces your presets: a name already taken gets a number.

```json
{ "presets": [ {
  "name": "My song",
  "amp": {
    "drive": 0.3, "blend": 0.25, "tone": 0.45, "comp": 0.35, "grunt": 0.45, "attack": 0.5,
    "low": 0.5, "low_mid": 1, "low_mid_hz": 400, "high_mid": 3, "high_mid_hz": 1500, "high": 1
  },
  "metronome": { "bpm": 122, "beats": 7, "sub": 3, "sound": "drums", "accents": ["accent", "alt", "normal", "alt", "accent", "alt", "normal"] }
} ] }
```

- Knobs go from 0 to 1, EQ gains from -12 to 12 dB. `low_mid_hz` goes from 150 to 1000, `high_mid_hz` from 600 to 3500.
- `metronome` is optional. `sub` is clicks per beat (1 to 4), `sound` is `click`, `wood` or `drums`, accents are `accent`, `alt`, `normal` or `mute`.
- Anything left out takes its default.

The included song presets are starting points, not reconstructions of the records. Presets and settings live in `~/Library/Application Support/lowend/presets.json` (macOS) or `%APPDATA%\lowend\presets.json` (Windows).

## Architecture

All Rust, one crate, split so porting touches one file:

```
src/pitch.rs   pitch detection (pYIN via `pyin`) + note/cents math. No I/O: runs on wasm as-is.
src/amp.rs     amp DSP. No I/O.
src/metronome.rs  metronome clock and synthesized sounds. No I/O.
src/presets.rs preset files and settings saved between runs.
src/link.rs    lock-free buffer from the input to the output callback.
src/audio.rs   input and output streams via `cpal`. The only platform-specific module.
src/i18n.rs    UI strings (IT, EN). Language follows the system, click the code to switch.
src/main.rs    UI with `egui`/`eframe` (runs native and in the browser).
```

Windows: same code, `cargo build`. Web/PWA: `eframe` on wasm + a Web Audio `audio.rs`.

## Design tokens

| Token | Value |
|---|---|
| `color/bg` | `#0B0B0C` |
| `color/line` | `#2A2A2E` |
| `color/text` | `#F2F2EF` |
| `color/muted` | `#6E6E74` |
| `color/ok` (in tune, ±5 ¢) | `#4ADE80` |
| `color/off` (out of tune) | `#F5A524` |

Fonts: [Geist / Geist Mono](https://vercel.com/font) (OFL, free for web and desktop).

## License

MIT
