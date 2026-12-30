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
    Low,
    Mid,
    High,
    Clean,
    Warm,
    Mean,
    Custom,
    Live,
    PlugIn,
    DeviceMismatch,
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
            (It | En, Low) => "LOW",
            (It | En, Mid) => "MID",
            (It | En, High) => "HIGH",
            (It, Clean) => "Pulito",
            (En, Clean) => "Clean",
            (It, Warm) => "Caldo",
            (En, Warm) => "Warm",
            (It, Mean) => "Cattivo",
            (En, Mean) => "Mean",
            (It, Custom) => "Personale",
            (En, Custom) => "Custom",
            (It | En, Live) => "LIVE",
            (It, PlugIn) => "Collega il basso, metti le cuffie col filo e accendi LIVE",
            (En, PlugIn) => "Plug in your bass, put on wired headphones and turn LIVE on",
            (It, DeviceMismatch) => "Ingresso e uscita non vanno insieme: usa la stessa scheda audio per entrambi",
            (En, DeviceMismatch) => "Input and output don't match: use the same audio interface for both",
        }
    }
}
