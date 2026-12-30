//! UI strings. Add a language: add a `Lang` variant and the compiler lists every missing string.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lang {
    It,
    En,
}

#[derive(Clone, Copy)]
pub enum Msg {
    PlayAString,
    NoMic,
    NoSpeaker,
    Standard,
    Tuner,
    Metronome,
    Volume,
    TimeSig,
    Sound,
    Rhythm,
    Tap,
    Click,
    Wood,
    Drums,
    Drive,
    Blend,
    Tone,
    Comp,
    Grunt,
    Attack,
    Low,
    High,
    Eq,
    Clean,
    Warm,
    Mean,
    Live,
    PlugIn,
    DeviceMismatch,
    PresetName,
    Save,
    Update,
    Import,
    Export,
    Delete,
    Imported,
    Exported,
    Failed,
    EqHint,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::It, Lang::En];

    /// System language, falling back to English.
    pub fn detect() -> Self {
        match sys_locale::get_locale() {
            Some(l) if l.starts_with("it") => Lang::It,
            _ => Lang::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "IT",
            Lang::En => "EN",
        }
    }

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&l| l == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn t(self, msg: Msg) -> &'static str {
        use {Lang::*, Msg::*};
        match (self, msg) {
            (It, PlayAString) => "Suona una corda",
            (En, PlayAString) => "Play a string",
            (It, NoMic) => "Ingresso audio non disponibile",
            (En, NoMic) => "Audio input unavailable",
            (It, NoSpeaker) => "Uscita audio non disponibile",
            (En, NoSpeaker) => "Audio output unavailable",
            (It, Standard) => "STANDARD",
            (En, Standard) => "STANDARD",
            (It, Tuner) => "ACCORDATORE",
            (En, Tuner) => "TUNER",
            (It, Metronome) => "METRONOMO",
            (En, Metronome) => "METRONOME",
            (It, Volume) => "VOLUME",
            (En, Volume) => "VOLUME",
            (It, TimeSig) => "TEMPO",
            (En, TimeSig) => "TIME SIG",
            (It, Sound) => "SUONO",
            (En, Sound) => "SOUND",
            (It, Rhythm) => "RITMO",
            (En, Rhythm) => "RHYTHM",
            (It | En, Tap) => "TAP",
            (It | En, Click) => "Click",
            (It, Wood) => "Legnetto",
            (En, Wood) => "Woodblock",
            (It, Drums) => "Batteria",
            (En, Drums) => "Drum kit",
            (It | En, Drive) => "DRIVE",
            (It | En, Blend) => "BLEND",
            (It | En, Tone) => "TONE",
            (It | En, Comp) => "COMP",
            (It | En, Grunt) => "GRUNT",
            (It | En, Attack) => "ATTACK",
            (It | En, Eq) => "EQ",
            (It | En, Low) => "LOW",
            (It | En, High) => "HIGH",
            (It, Clean) => "Pulito",
            (En, Clean) => "Clean",
            (It, Warm) => "Caldo",
            (En, Warm) => "Warm",
            (It, Mean) => "Cattivo",
            (En, Mean) => "Mean",
            (It | En, Live) => "LIVE",
            (It, PlugIn) => "Collega il basso, metti le cuffie col filo e accendi LIVE",
            (En, PlugIn) => "Plug in your bass, put on wired headphones and turn LIVE on",
            (It, DeviceMismatch) => "Ingresso e uscita non vanno insieme: usa la stessa scheda audio per entrambi",
            (En, DeviceMismatch) => "Input and output don't match: use the same audio interface for both",
            (It, PresetName) => "Nome del preset",
            (En, PresetName) => "Preset name",
            (It, Save) => "Salva",
            (En, Save) => "Save",
            (It, Update) => "Aggiorna",
            (En, Update) => "Update",
            (It, Import) => "Importa",
            (En, Import) => "Import",
            (It, Export) => "Esporta",
            (En, Export) => "Export",
            (It, Delete) => "Elimina?",
            (En, Delete) => "Delete?",
            (It, Imported) => "Preset importati:",
            (En, Imported) => "Presets imported:",
            (It, Exported) => "Preset esportati:",
            (En, Exported) => "Presets exported:",
            (It, Failed) => "Non riuscito:",
            (En, Failed) => "Failed:",
            (It, EqHint) => "Trascina i punti. Doppio clic per azzerare.",
            (En, EqHint) => "Drag the points. Double-click to reset.",
        }
    }
}
