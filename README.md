# lowend

A tiny, minimal bass practice app: a live **amp**, with a **tuner** and a **metronome** one click away.

- **Amp**: gate, compressor, drive with clean blend, tone, 3-band EQ, three starting sounds. Everything on one screen.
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

## Architecture

All Rust, one crate, split so porting touches one file:

```
src/pitch.rs   pitch detection (pYIN via `pyin`) + note/cents math. No I/O: runs on wasm as-is.
src/amp.rs     amp DSP. No I/O.
src/metronome.rs  metronome clock and synthesized sounds. No I/O.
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
