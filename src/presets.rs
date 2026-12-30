//! Named presets: JSON import/export and the file that remembers them between runs.

use crate::amp::{self, Voice};
use crate::metronome;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Songs and styles to start from, copied into the user's own presets on first run.
const FACTORY: &str = include_str!("../assets/presets.json");
const MAX_NAME: usize = 40;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    #[serde(default)]
    pub amp: Voice,
    /// Tempo, time signature and accents of the song. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metronome: Option<metronome::Settings>,
}

/// Reads one preset, a list of presets, or `{"presets": [...]}`.
pub fn parse(text: &str) -> Result<Vec<Preset>, String> {
    use serde_json::Value;
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let items = match value {
        Value::Array(list) => list,
        Value::Object(mut o) if o.contains_key("presets") => match o.remove("presets") {
            Some(Value::Array(list)) => list,
            _ => return Err("\"presets\" is not a list".into()),
        },
        one => vec![one],
    };
    let read = |(i, item)| {
        let mut p: Preset = serde_json::from_value(item).map_err(|e| format!("#{}: {e}", i + 1))?;
        p.name = clean_name(&p.name).ok_or(format!("#{}: empty name", i + 1))?;
        p.amp = p.amp.sanitized();
        p.metronome = p.metronome.map(|m| m.sanitized());
        Ok(p)
    };
    items.into_iter().enumerate().map(read).collect()
}

pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    (!name.is_empty()).then_some(name)
}

pub fn export(presets: &[Preset]) -> String {
    serde_json::to_string_pretty(&serde_json::json!({ "presets": presets })).expect("presets are plain data")
}

/// Adds imported presets without ever replacing one of the user's: a taken name gets a number.
/// Exact copies are skipped. Returns how many were added.
pub fn merge(library: &mut Vec<Preset>, new: Vec<Preset>) -> usize {
    let before = library.len();
    for mut p in new {
        if library.contains(&p) {
            continue;
        }
        let base = p.name.clone();
        let mut n = 2;
        while library.iter().any(|q| q.name == p.name) {
            p.name = format!("{base} {n}");
            n += 1;
        }
        library.push(p);
    }
    library.len() - before
}

/// Everything remembered between runs.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub presets: Vec<Preset>,
    /// Position of the preset in use, starters included.
    pub loaded: usize,
    pub amp: Voice,
    pub volume: f32,
    pub metronome: metronome::Settings,
    pub metronome_volume: f32,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            presets: parse(FACTORY).expect("factory presets are valid (tested)"),
            loaded: 0,
            amp: Voice::CLEAN,
            volume: amp::Settings::default().volume,
            metronome: Default::default(),
            metronome_volume: metronome::Settings::default().volume,
        }
    }
}

impl Saved {
    /// First run gives the defaults. A damaged file is set aside, never overwritten.
    pub fn load(path: &Path) -> Result<Saved, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
            Err(e) => return Err(e.to_string()),
        };
        let read = parse(&text).and_then(|presets| {
            let saved: Saved = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let unit = |v: f32, d: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { d };
            Ok(Saved {
                presets,
                amp: saved.amp.sanitized(),
                metronome: saved.metronome.sanitized(),
                volume: unit(saved.volume, 0.6),
                metronome_volume: unit(saved.metronome_volume, 1.0),
                ..saved
            })
        });
        match read {
            Ok(saved) => Ok(saved),
            Err(_) => {
                std::fs::rename(path, path.with_extension("damaged.json")).map_err(|e| e.to_string())?;
                Ok(Saved::default())
            }
        }
    }

    pub fn store(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        // Write aside and swap, so a crash can't leave half a file.
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, text).and_then(|_| std::fs::rename(&temp, path)).map_err(|e| e.to_string())
    }
}

/// Where the file lives, following each system's convention.
pub fn file() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else if cfg!(windows) {
        var("APPDATA")?
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?
    };
    Some(dir.join("lowend").join("presets.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metronome::Level;

    fn named(name: &str, drive: f32) -> Preset {
        Preset { name: name.into(), amp: Voice { drive, ..Voice::CLEAN }, metronome: None }
    }

    #[test]
    fn factory_presets_are_valid_and_in_range() {
        let raw: serde_json::Value = serde_json::from_str(FACTORY).unwrap();
        let known = serde_json::to_value(Voice::CLEAN).unwrap();
        for (item, p) in raw["presets"].as_array().unwrap().iter().zip(parse(FACTORY).unwrap()) {
            // A typo in a key would be ignored silently; a value out of range would be clamped.
            for (key, value) in item["amp"].as_object().unwrap() {
                assert!(known.get(key).is_some(), "{}: unknown knob {key}", p.name);
                let got = serde_json::to_value(p.amp).unwrap()[key].as_f64().unwrap();
                assert!((got - value.as_f64().unwrap()).abs() < 1e-4, "{}: {key}", p.name);
            }
        }
        let money = parse(FACTORY).unwrap().into_iter().find(|p| p.name == "Money").unwrap().metronome.unwrap();
        assert_eq!((money.beats, money.levels[1]), (7, Level::Alt));
    }

    #[test]
    fn reads_every_shape_of_file() {
        let one = r#"{"name": " Solo ", "amp": {"drive": 0.9}}"#;
        let p = parse(one).unwrap();
        assert_eq!(p, [named("Solo", 0.9)]);
        assert_eq!(parse(&format!("\u{feff}[{one}, {one}]")).unwrap().len(), 2);
        assert_eq!(parse(&export(&p)).unwrap(), p);
        for bad in ["", "nope", r#"{"amp": {}}"#, r#"{"name": "  "}"#, r#"{"presets": 3}"#, r#"[{"name": "x", "amp": {"drive": "loud"}}]"#] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hostile_metronome_values_are_repaired() {
        let text = r#"{"name": "x", "metronome": {"bpm": 1e9, "beats": 0, "sub": 0, "accents": ["mute"]}}"#;
        let m = parse(text).unwrap()[0].metronome.unwrap();
        assert_eq!((m.bpm, m.beats, m.sub), (metronome::MAX_BPM, 2, 1));
        assert_eq!((m.levels[0], m.levels[6]), (Level::Mute, Level::Normal));
    }

    #[test]
    fn import_never_replaces_a_preset() {
        let mut lib = vec![named("Money", 0.1)];
        assert_eq!(merge(&mut lib, vec![named("Money", 0.1), named("Money", 0.5), named("Funk", 0.2)]), 2);
        let names: Vec<_> = lib.iter().map(|p| (p.name.as_str(), p.amp.drive)).collect();
        assert_eq!(names, [("Money", 0.1), ("Money 2", 0.5), ("Funk", 0.2)]);
    }

    #[test]
    fn survives_restart_and_damage() {
        let dir = std::env::temp_dir().join(format!("lowend-test-{}", std::process::id()));
        let path = dir.join("presets.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Saved::load(&path).unwrap(), Saved::default()); // first run
        let mut s = Saved { volume: 0.3, loaded: 2, metronome_volume: 0.5, ..Saved::default() };
        s.presets = vec![named("Mio", 0.77)];
        s.metronome.bpm = 97.5;
        s.store(&path).unwrap();
        s.store(&path).unwrap(); // replaces the old file
        assert_eq!(Saved::load(&path).unwrap(), s);
        // Deleting every preset is respected, the songs don't come back.
        Saved { presets: vec![], ..s }.store(&path).unwrap();
        assert!(Saved::load(&path).unwrap().presets.is_empty());
        std::fs::write(&path, "{ half a fi").unwrap();
        assert_eq!(Saved::load(&path).unwrap(), Saved::default());
        assert_eq!(std::fs::read_to_string(dir.join("presets.damaged.json")).unwrap(), "{ half a fi");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
