//! Settings, memory and chat history, stored in %APPDATA%\companion-rs.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    let dir = match std::env::var_os("COMPANION_DATA") {
        Some(d) => PathBuf::from(d),
        None => std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| ".".into()).join("companion-rs"),
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub const PERSONALITIES: &[(&str, &str)] = &[
    ("Chill", "Laid-back and easygoing, like a good friend hanging out on the couch next to them. Light humor, never pushy."),
    ("Hype", "Energetic and enthusiastic. Gets excited about their wins, cheers them on, playful trash talk about games."),
    ("Calm", "Gentle, soft-spoken and patient. A calming presence that helps them slow down when things feel like a lot."),
    ("Funny", "Witty and playful. Jokes around a lot, teases kindly, but knows when to be serious."),
];

pub const MODELS: &[(&str, &str)] = &[
    ("sonnet", "Sonnet (balanced)"),
    ("haiku", "Haiku (fastest)"),
    ("opus", "Opus (smartest, slower)"),
];

/// Piper voices: (id, label). Files come from huggingface.co/rhasspy/piper-voices.
pub const VOICES: &[(&str, &str)] = &[
    ("en_US-lessac-medium", "Lessac (US, warm)"),
    ("en_US-amy-medium", "Amy (US, bright)"),
    ("en_US-ryan-medium", "Ryan (US, male)"),
    ("en_US-hfc_female-medium", "HFC (US, female)"),
    ("en_US-joe-medium", "Joe (US, male)"),
    ("en_GB-alba-medium", "Alba (Scottish)"),
    ("en_GB-northern_english_male-medium", "Northern English (male)"),
];

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// The companion's name.
    pub name: String,
    /// What it calls you.
    pub user_name: String,
    /// One of PERSONALITIES, or "Custom".
    pub personality: String,
    pub custom_personality: String,
    /// Anything it should know about the user, in their own words. Stays in settings.json.
    pub about_you: String,
    pub model: String,
    /// Read replies out loud.
    pub speak_replies: bool,
    pub voice: String,
    /// 0..=1.5
    pub volume: f32,
    /// 0.7 (fast) ..= 1.4 (slow)
    pub speech_speed: f32,
    /// Semitones up or down, for every voice.
    pub voice_pitch: f32,
    pub talk_hotkey: String,
    pub show_hotkey: String,
    /// Minutes of quiet before it checks in; 0 = never.
    /// How often it starts talking on its own: 0 only when I talk, 1 now and then, 2 a lot.
    pub reach_out: u8,
    pub speak_checkins: bool,
    /// Tell it which app/window is in front.
    pub share_app: bool,
    pub always_on_top: bool,
    /// Override for the Claude Code executable.
    pub claude_path: String,
    /// Stop listening after this many seconds of silence.
    pub silence_secs: f32,
    /// "en" (English only, fast on the processor) or "he-en" (Hebrew and English, on the GPU).
    pub languages: String,
    /// Speak with Azure's natural voices (when a key is set); otherwise the local Piper voice.
    pub natural_voice: bool,
    pub azure_region: String,
    pub azure_voice_en: String,
    pub azure_voice_he: String,
    /// "claude" (your Claude subscription; push to talk) or "gemini" (Gemini Live; always listening).
    pub engine: String,
    pub gemini_voice: String,
    /// With speakers the mic is muted while Gemini talks, so it doesn't hear itself.
    pub headphones: bool,
    /// Big face instead of the chat (like a voice call).
    pub talk_view: bool,
    /// Profile picture file name in the data folder ("" = just the initial).
    pub avatar: String,
    pub avatar_crop: crate::avatar::Crop,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            name: "Buddy".into(),
            user_name: String::new(),
            personality: "Chill".into(),
            custom_personality: String::new(),
            about_you: String::new(),
            model: "sonnet".into(),
            speak_replies: true,
            voice: VOICES[0].0.into(),
            volume: 0.8,
            speech_speed: 1.0,
            voice_pitch: 0.0,
            talk_hotkey: "Ctrl+Alt+Space".into(),
            show_hotkey: "Ctrl+Alt+C".into(),
            reach_out: 1,
            speak_checkins: false,
            share_app: true,
            always_on_top: false,
            claude_path: String::new(),
            silence_secs: 1.3,
            languages: "en".into(),
            natural_voice: true,
            azure_region: String::new(),
            azure_voice_en: crate::azure::EN_VOICES[0].0.into(),
            azure_voice_he: crate::azure::HE_VOICES[0].0.into(),
            engine: "claude".into(),
            gemini_voice: String::new(),
            headphones: true,
            talk_view: false,
            avatar: String::new(),
            avatar_crop: Default::default(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        std::fs::read_to_string(data_dir().join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = write_atomic(&data_dir().join("settings.json"), s.as_bytes());
        }
    }
    pub fn personality_text(&self) -> String {
        if self.personality == "Custom" && !self.custom_personality.trim().is_empty() {
            return self.custom_personality.trim().to_string();
        }
        PERSONALITIES
            .iter()
            .find(|(n, _)| *n == self.personality)
            .unwrap_or(&PERSONALITIES[0])
            .1
            .to_string()
    }
    pub fn gemini(&self) -> bool {
        self.engine == "gemini"
    }
    pub fn hebrew(&self) -> bool {
        self.languages == "he-en"
    }
    pub fn user(&self) -> String {
        let n = self.user_name.trim();
        if n.is_empty() { "your friend".into() } else { n.into() }
    }
}

pub fn write_atomic(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

// ------------------------------------------------------------------ memory

pub fn memory_path() -> PathBuf {
    data_dir().join("memory.txt")
}

pub fn load_memory() -> String {
    std::fs::read_to_string(memory_path()).unwrap_or_default()
}

pub fn save_memory(text: &str) {
    let _ = write_atomic(&memory_path(), text.as_bytes());
}

/// Adds facts from `<remember>` tags, skipping ones it already has.
pub fn remember(facts: &[String]) {
    let mut mem = load_memory();
    let mut changed = false;
    for f in facts {
        let f = f.trim().replace('\n', " ");
        if f.is_empty() || mem.lines().any(|l| l.trim_start_matches("- ").eq_ignore_ascii_case(&f)) {
            continue;
        }
        if !mem.is_empty() && !mem.ends_with('\n') {
            mem.push('\n');
        }
        mem.push_str("- ");
        mem.push_str(&f);
        mem.push('\n');
        changed = true;
    }
    if changed {
        save_memory(&mem);
    }
}

// ------------------------------------------------------------------ chat history

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Role {
    User,
    Buddy,
    /// Small grey line (errors, "chat cleared").
    Note,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Msg {
    pub role: Role,
    pub text: String,
    /// Unix seconds.
    pub ts: i64,
    #[serde(default)]
    pub looked: bool,
    #[serde(default)]
    pub voice: bool,
    #[serde(default)]
    pub checkin: bool,
}

impl Msg {
    pub fn new(role: Role, text: impl Into<String>) -> Msg {
        Msg { role, text: text.into(), ts: chrono::Utc::now().timestamp(), looked: false, voice: false, checkin: false }
    }
}

const KEEP: usize = 400;

pub fn load_history() -> Vec<Msg> {
    let Ok(s) = std::fs::read_to_string(data_dir().join("history.json")) else { return vec![] };
    serde_json::from_str(&s).unwrap_or_default()
}

pub fn save_history(msgs: &[Msg]) {
    let start = msgs.len().saturating_sub(KEEP);
    if let Ok(s) = serde_json::to_string(&msgs[start..]) {
        let _ = write_atomic(&data_dir().join("history.json"), s.as_bytes());
    }
}
