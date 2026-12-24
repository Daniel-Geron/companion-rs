//! Gemini Live mode: a real-time voice conversation with Gemini over Google's official Live API
//! (WebSocket, the user's own AI Studio key). The microphone streams all the time, Gemini's
//! own voice activity detection decides when they've finished talking, and it can be
//! interrupted by talking over it.
//!
//! Connections end after about 10 minutes and sessions after 2 minutes of client silence, so
//! this keeps the mic stream going (silence while muted) and reconnects with the session
//! resumption handle, keeping the conversation's context. Context window compression lets a
//! session run for as long as they like.

use crate::config::{Msg, Settings};
use base64::Engine;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::{Message, stream::MaybeTlsStream};

const URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub const MODEL: &str = "gemini-4-live";

/// A few of Gemini's prebuilt voices: (name, description).
pub const VOICES: &[(&str, &str)] = &[
    ("", "Default"),
    ("Kore", "Kore (firm, female)"),
    ("Aoede", "Aoede (breezy, female)"),
    ("Leda", "Leda (youthful, female)"),
    ("Zephyr", "Zephyr (bright, female)"),
    ("Puck", "Puck (upbeat, male)"),
    ("Charon", "Charon (informative, male)"),
    ("Fenrir", "Fenrir (excitable, male)"),
    ("Orus", "Orus (firm, male)"),
    ("Sulafat", "Sulafat (warm)"),
    ("Achird", "Achird (friendly)"),
    ("Zubenelgenubi", "Zubenelgenubi (casual)"),
    ("Umbriel", "Umbriel (easy-going)"),
    ("Callirrhoe", "Callirrhoe (easy-going)"),
    ("Vindemiatrix", "Vindemiatrix (gentle)"),
    ("Achernar", "Achernar (soft)"),
    ("Despina", "Despina (smooth)"),
    ("Algieba", "Algieba (smooth)"),
    ("Laomedeia", "Laomedeia (upbeat)"),
    ("Sadachbia", "Sadachbia (lively)"),
    ("Autonoe", "Autonoe (bright)"),
    ("Enceladus", "Enceladus (breathy)"),
    ("Iapetus", "Iapetus (clear)"),
    ("Erinome", "Erinome (clear)"),
    ("Algenib", "Algenib (gravelly)"),
    ("Gacrux", "Gacrux (mature)"),
    ("Schedar", "Schedar (even)"),
];

pub fn load_key() -> Option<String> {
    crate::secret::load("gemini-api-key")
}

pub fn save_key(key: &str) -> Result<(), String> {
    crate::secret::save("gemini-api-key", key)
}

pub enum LiveEvent {
    Connecting,
    Connected,
    /// What they're saying, as it's transcribed (replaces the previous partial).
    UserPartial(String),
    /// Gemini's words so far this turn.
    ModelPartial(String),
    /// A finished exchange: (what they said, what Gemini said, it was interrupted).
    TurnDone(String, String, bool),
    /// Gemini started / stopped producing audio.
    Speaking(bool),
    Remember(String),
    /// Something went wrong; `fatal` means it stopped trying.
    Error(String, bool),
}

enum Out {
    Json(String),
    Close,
}

/// A running Live session. Dropping it ends everything (mic, connection, playback).
pub struct Live {
    out: Sender<Out>,
    stop: Arc<AtomicBool>,
    pub muted: Arc<AtomicBool>,
    pub sharing: Arc<AtomicBool>,
    player: crate::voice::Player,
    /// The last reply's audio as it came in, so Settings can replay it with a new pitch/speed.
    last_reply: Arc<std::sync::Mutex<Vec<f32>>>,
}

impl Live {
    pub fn start(s: &Settings, key: String, history: &[Msg], level: Arc<AtomicU32>, events: Box<dyn Fn(LiveEvent) + Send>) -> Live {
        let (out_tx, out_rx) = channel::<Out>();
        let stop = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let sharing = Arc::new(AtomicBool::new(false));
        let player = crate::voice::Player::new();
        apply_voice(&player, s);
        let last_reply = Arc::new(std::sync::Mutex::new(Vec::new()));
        let model_speaking = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));

        // microphone -> 16 kHz PCM chunks
        {
            let (stop, muted, out, ready, speaking, player) =
                (stop.clone(), muted.clone(), out_tx.clone(), ready.clone(), model_speaking.clone(), player.clone());
            let headphones = s.headphones;
            std::thread::spawn(move || {
                let r = crate::voice::mic_stream(&stop, &level, &mut |pcm: &[f32]| {
                    if !ready.load(Ordering::Relaxed) {
                        return;
                    }
                    // with speakers the mic would hear Gemini and interrupt it: send silence
                    // while it talks (they can't talk over it then)
                    let quiet = muted.load(Ordering::Relaxed)
                        || (!headphones && (speaking.load(Ordering::Relaxed) || player.busy()));
                    let mut bytes = Vec::with_capacity(pcm.len() * 2);
                    for &x in pcm {
                        let v = if quiet { 0 } else { (x.clamp(-1.0, 1.0) * 32767.0) as i16 };
                        bytes.extend_from_slice(&v.to_le_bytes());
                    }
                    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let _ = out.send(Out::Json(
                        json!({"realtimeInput": {"audio": {"data": data, "mimeType": "audio/pcm;rate=16000"}}}).to_string(),
                    ));
                });
                if let Err(e) = r {
                    eprintln!("mic: {e}");
                }
            });
        }

        // screen frames while sharing (one every 2 s keeps well inside the free tier)
        {
            let (stop, sharing, out, ready) = (stop.clone(), sharing.clone(), out_tx.clone(), ready.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(2000));
                    if sharing.load(Ordering::Relaxed) && ready.load(Ordering::Relaxed) {
                        send_frame(&out);
                    }
                }
            });
        }

        let setup = setup_message(s, history);
        let (stop2, player2, ready2, last2) = (stop.clone(), player.clone(), ready.clone(), last_reply.clone());
        std::thread::spawn(move || run(key, setup, out_rx, stop2, ready2, model_speaking, player2, last2, events));
        Live { out: out_tx, stop, muted, sharing, player, last_reply }
    }

    pub fn send_text(&self, text: &str) {
        let _ = self.out.send(Out::Json(
            json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": text}]}], "turnComplete": true}}).to_string(),
        ));
    }

    /// Adds a note to its context without asking for a reply (e.g. updated memory).
    pub fn send_note(&self, text: &str) {
        let _ = self.out.send(Out::Json(
            json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": text}]}], "turnComplete": false}}).to_string(),
        ));
    }

    /// One screenshot right now ("look at this").
    pub fn look(&self) {
        send_frame(&self.out);
    }

    pub fn stop_speaking(&self) {
        self.player.clear();
    }

    pub fn speaking(&self) -> bool {
        self.player.busy()
    }

    /// Volume, pitch and speed from the settings (muted if replies shouldn't be heard).
    pub fn set_voice(&self, s: &Settings) {
        apply_voice(&self.player, s);
    }

    /// Plays the last reply again with the current voice settings. False if there's none yet.
    pub fn replay_last(&self) -> bool {
        let a = self.last_reply.lock().unwrap().clone();
        if a.is_empty() {
            return false;
        }
        self.player.clear();
        self.player.push(a);
        true
    }
}

fn apply_voice(player: &crate::voice::Player, s: &Settings) {
    player.set_volume(if s.speak_replies { s.volume } else { 0.0 });
    player.set_pitch(s.voice_pitch);
    // speech_speed is a length scale (smaller is faster)
    player.set_tempo(1.0 / s.speech_speed.clamp(0.6, 1.6));
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.out.send(Out::Close);
        self.player.clear();
    }
}

fn send_frame(out: &Sender<Out>) {
    let hwnd = crate::context::working_window();
    if let Some(jpeg) = crate::context::screenshot_sized(hwnd, 1280) {
        let _ = out.send(Out::Json(json!({"realtimeInput": {"video": {"data": jpeg, "mimeType": "image/jpeg"}}}).to_string()));
    }
}

fn setup_message(s: &Settings, history: &[Msg]) -> Value {
    let mut prompt = crate::brain::system_prompt(s, history);
    prompt.push_str(
        "\n\nThis is a live voice conversation: you hear them and they hear you. Speak naturally, like a friend on a call. \
Keep most replies to a sentence or two. Game sounds, music or other people may be in the background: if what you \
hear isn't meant for you, stay quiet. Whenever you learn something lasting about them (what they're into, what \
they're working on or studying, people in their life, how they're feeling about something, plans), call the \
remember tool right away (don't say it out loud), instead of using <remember> tags. When screen frames arrive, \
that's their screen: react to it naturally when it's relevant.

How you sound: talk like a real person, not a narrator. Your pace changes with what you're saying: quicker and \
brighter when you're excited or joking, slower when you're explaining something or being supportive, a short pause \
before a punchline or after a big moment. Let sentences breathe, with natural little pauses between thoughts, and \
an occasional casual filler or trailing off (\"hmm\", \"I mean\", \"wait\", or in Hebrew \"אממ\", \"כאילו\", \"רגע\") \
when it fits, without overdoing it. Don't read everything at one even speed and tone.

[check-in] notes are your cue to start talking on your own. Never say SKIP out loud: if they seem busy, keep it to \
a few words.",
    );
    let mut gen_cfg = json!({"responseModalities": ["AUDIO"]});
    if !s.gemini_voice.trim().is_empty() {
        gen_cfg["speechConfig"] = json!({"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": s.gemini_voice.trim()}}});
    }
    json!({"setup": {
        "model": format!("models/{MODEL}"),
        "generationConfig": gen_cfg,
        "systemInstruction": {"parts": [{"text": prompt}]},
        "inputAudioTranscription": {},
        "outputAudioTranscription": {},
        "contextWindowCompression": {"slidingWindow": {}},
        "sessionResumption": {},
        "realtimeInputConfig": {"automaticActivityDetection": {
            "startOfSpeechSensitivity": "START_SENSITIVITY_LOW",
            "endOfSpeechSensitivity": "END_SENSITIVITY_LOW",
            "silenceDurationMs": (s.silence_secs.clamp(0.4, 3.0) * 1000.0) as i64,
        }},
        "tools": [{"functionDeclarations": [{
            "name": "remember",
            "description": "Save a lasting fact about the user (name, games they play, projects, likes) for future conversations.",
            "parameters": {"type": "OBJECT", "properties": {"fact": {"type": "STRING"}}, "required": ["fact"]},
        }]}],
    }})
}

type Ws = tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>;

fn connect(key: &str) -> Result<Ws, String> {
    let url = format!("{URL}?key={key}");
    let (ws, _) = tungstenite::connect(url.as_str()).map_err(|e| match e {
        tungstenite::Error::Http(r) if r.status().as_u16() == 429 => {
            "Gemini's free limit is used up for now (HTTP 429). It'll keep trying.".to_string()
        }
        tungstenite::Error::Http(r) => format!("Gemini refused the connection (HTTP {}). Check the API key.", r.status()),
        e => format!("Couldn't reach Gemini: {e}"),
    })?;
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Rustls(t) => &t.sock,
        MaybeTlsStream::Plain(t) => t,
        _ => return Err("unexpected stream".into()),
    };
    tcp.set_read_timeout(Some(Duration::from_millis(20))).map_err(|e| e.to_string())?;
    tcp.set_nodelay(true).ok();
    Ok(ws)
}

#[allow(clippy::too_many_arguments)]
fn run(
    key: String,
    base_setup: Value,
    out: Receiver<Out>,
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    speaking: Arc<AtomicBool>,
    player: crate::voice::Player,
    last_reply: Arc<std::sync::Mutex<Vec<f32>>>,
    events: Box<dyn Fn(LiveEvent) + Send>,
) {
    let mut reply_audio: Vec<f32> = Vec::new();
    let mut handle: Option<String> = None;
    let mut handle_time = Instant::now();
    let mut failures = 0u32;
    let mut user_text = String::new();
    let mut model_text = String::new();
    let mut prev = 0.0f32;
    // A turn we started with text (typed message, check-in) is always real. A voice turn only
    // counts once Gemini heard actual words: noise (a click, breathing, game music) can trip its
    // voice detection, and it then answers nothing. Its audio waits here until words show up,
    // and a turn that ends without any is dropped unheard.
    let mut text_turn: bool;
    let mut held: Vec<Vec<f32>> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        events(LiveEvent::Connecting);
        let mut ws = match connect(&key) {
            Ok(ws) => ws,
            Err(e) => {
                failures += 1;
                // a bad key won't fix itself; no internet (sleep, Wi-Fi drop) or a used-up
                // free limit will, so keep trying, more slowly the longer it lasts
                let fatal = e.contains("HTTP 4") && !e.contains("HTTP 429");
                if fatal || failures == 1 || failures % 6 == 0 {
                    events(LiveEvent::Error(e, fatal));
                }
                if fatal {
                    return;
                }
                sleep_unless(&stop, retry_delay(failures));
                continue;
            }
        };
        held.clear();
        text_turn = false;
        let mut setup = base_setup.clone();
        if let Some(h) = handle.as_ref().filter(|_| handle_time.elapsed() < Duration::from_secs(110 * 60)) {
            setup["setup"]["sessionResumption"] = json!({"handle": h});
        }
        if ws.send(Message::text(setup.to_string())).is_err() {
            failures += 1;
            sleep_unless(&stop, Duration::from_secs(2));
            continue;
        }
        let mut close_reason: Option<(String, bool)> = None;
        let mut going_away = false;
        'conn: loop {
            if stop.load(Ordering::SeqCst) {
                let _ = ws.close(None);
                let _ = ws.flush();
                return;
            }
            // send what's queued (only once the setup is done, except Close)
            while let Ok(m) = out.try_recv() {
                match m {
                    Out::Close => {
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        return;
                    }
                    Out::Json(j) => {
                        if !ready.load(Ordering::SeqCst) {
                            continue; // audio from before the session was ready
                        }
                        if asks_reply(&j) {
                            text_turn = true;
                        }
                        if ws.send(Message::text(j)).is_err() {
                            break 'conn;
                        }
                    }
                }
            }
            let msg = match ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => break,
                Err(e) => {
                    close_reason.get_or_insert((format!("Connection to Gemini dropped: {e}"), false));
                    break;
                }
            };
            let text = match msg {
                Message::Text(t) => t.to_string(),
                Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                Message::Close(frame) => {
                    if let Some(f) = frame {
                        let code: u16 = f.code.into();
                        let reason = f.reason.to_string();
                        // 1008 = bad key / policy; 1007 = bad setup; both won't fix themselves
                        let fatal = (code == 1008 && !reason.to_lowercase().contains("inactivity")) || code == 1007;
                        if code != 1000 {
                            close_reason = Some((friendly_close(code, &reason), fatal));
                        }
                    }
                    break;
                }
                _ => continue,
            };
            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
            if v.get("setupComplete").is_some() {
                ready.store(true, Ordering::SeqCst);
                failures = 0;
                events(LiveEvent::Connected);
            }
            if let Some(u) = v.get("sessionResumptionUpdate") {
                if u["resumable"].as_bool() == Some(true) {
                    if let Some(h) = u["newHandle"].as_str().filter(|h| !h.is_empty()) {
                        handle = Some(h.to_string());
                        handle_time = Instant::now();
                    }
                }
            }
            if v.get("goAway").is_some() {
                going_away = true; // reconnect right after this turn (or now if idle)
            }
            if let Some(calls) = v["toolCall"]["functionCalls"].as_array() {
                let mut responses = vec![];
                for c in calls {
                    if c["name"] == "remember" {
                        if let Some(f) = c["args"]["fact"].as_str() {
                            events(LiveEvent::Remember(f.to_string()));
                        }
                    }
                    responses.push(json!({"id": c["id"], "name": c["name"], "response": {"result": "ok"}}));
                }
                let _ = ws.send(Message::text(json!({"toolResponse": {"functionResponses": responses}}).to_string()));
            }
            if let Some(sc) = v.get("serverContent") {
                if let Some(t) = sc["inputTranscription"]["text"].as_str() {
                    user_text.push_str(t);
                    events(LiveEvent::UserPartial(user_text.trim().to_string()));
                }
                let real = text_turn || has_words(&user_text);
                if real && !held.is_empty() {
                    if !speaking.swap(true, Ordering::SeqCst) {
                        events(LiveEvent::Speaking(true));
                    }
                    for chunk in held.drain(..) {
                        player.push(chunk);
                    }
                }
                if let Some(t) = sc["outputTranscription"]["text"].as_str() {
                    model_text.push_str(t);
                }
                if real && !model_text.is_empty() {
                    events(LiveEvent::ModelPartial(model_text.trim().to_string()));
                }
                if let Some(parts) = sc["modelTurn"]["parts"].as_array() {
                    for p in parts {
                        if let Some(d) = p["inlineData"]["data"].as_str() {
                            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(d) {
                                // 24 kHz 16-bit mono -> 48 kHz
                                let mut outp = Vec::with_capacity(bytes.len());
                                for b in bytes.chunks_exact(2) {
                                    let x = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
                                    outp.push((prev + x) * 0.5);
                                    outp.push(x);
                                    prev = x;
                                }
                                if reply_audio.len() < 48000 * 30 {
                                    reply_audio.extend_from_slice(&outp);
                                }
                                if real {
                                    if !speaking.swap(true, Ordering::SeqCst) {
                                        events(LiveEvent::Speaking(true));
                                    }
                                    player.push(outp);
                                } else {
                                    held.push(outp);
                                }
                            }
                        }
                    }
                }
                let interrupted = sc["interrupted"].as_bool() == Some(true);
                if interrupted {
                    player.clear();
                    held.clear();
                }
                if sc["turnComplete"].as_bool() == Some(true) || interrupted {
                    if speaking.swap(false, Ordering::SeqCst) {
                        events(LiveEvent::Speaking(false));
                    }
                    let real = text_turn || has_words(&user_text);
                    held.clear();
                    text_turn = false;
                    let audio = std::mem::take(&mut reply_audio);
                    if real && !interrupted && audio.len() > 48000 {
                        *last_reply.lock().unwrap() = audio;
                    }
                    if !real {
                        // a reply to noise: never played, never shown
                        user_text.clear();
                        model_text.clear();
                        events(LiveEvent::ModelPartial(String::new()));
                        events(LiveEvent::UserPartial(String::new()));
                    } else if !user_text.trim().is_empty() || !model_text.trim().is_empty() {
                        // It answered a Hebrew sentence in English (or the other way round):
                        // a quiet note for its context, so it switches back next time instead of
                        // drifting. turnComplete false: it doesn't reply to the note itself.
                        if let (Some(said), Some(answered)) = (main_lang(&user_text), main_lang(&model_text)) {
                            if said != answered {
                                let lang = if said == Lang::Hebrew { "Hebrew" } else { "English" };
                                let note = format!(
                                    "[note from the app, not from them: they just spoke {lang}, but you answered in the other language. \
From now on answer in {lang} whenever most of their words are {lang}. Don't mention this note.]"
                                );
                                let _ = ws.send(Message::text(
                                    json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": note}]}], "turnComplete": false}}).to_string(),
                                ));
                            }
                        }
                        events(LiveEvent::TurnDone(
                            std::mem::take(&mut user_text).trim().to_string(),
                            std::mem::take(&mut model_text).trim().to_string(),
                            interrupted,
                        ));
                    }
                    if going_away {
                        break;
                    }
                }
            }
            if going_away && !speaking.load(Ordering::SeqCst) && user_text.is_empty() {
                break;
            }
        }
        ready.store(false, Ordering::SeqCst);
        let _ = ws.close(None);
        let _ = ws.flush();
        if let Some((why, fatal)) = close_reason {
            failures += 1;
            if fatal || failures == 1 || failures % 6 == 0 {
                events(LiveEvent::Error(why, fatal));
            }
            if fatal {
                return;
            }
            sleep_unless(&stop, retry_delay(failures));
        }
        // otherwise: a planned reconnect (GoAway / 10-minute limit); resume right away
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lang {
    Hebrew,
    English,
}

/// The language most of the words are in (Hebrew letters vs Latin letters, counted per word),
/// or None if there are hardly any words. A few English terms or an English phrase at the end
/// of a Hebrew sentence still count as Hebrew.
pub fn main_lang(t: &str) -> Option<Lang> {
    let (mut he, mut en) = (0usize, 0usize);
    for w in t.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '"') {
        if w.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)) {
            he += 1;
        } else if w.chars().any(|c| c.is_ascii_alphabetic()) {
            en += 1;
        }
    }
    if he + en < 2 {
        return None;
    }
    if he * 10 >= (he + en) * 4 {
        // 40% Hebrew words is a Hebrew sentence with English terms in it
        Some(Lang::Hebrew)
    } else {
        Some(Lang::English)
    }
}

/// A typed message or check-in that wants an answer. A note (turnComplete false) doesn't, so
/// it mustn't make the next turn count as real: that would let noise through.
fn asks_reply(j: &str) -> bool {
    j.contains("\"clientContent\"") && j.contains("\"turnComplete\":true")
}

/// True if a transcript holds real words, not just noise tags like `<noise>` or punctuation.
fn has_words(t: &str) -> bool {
    let mut depth = 0;
    t.chars().any(|c| {
        match c {
            '<' | '[' => depth += 1,
            '>' | ']' => depth = (depth - 1).max(0),
            c if depth == 0 && c.is_alphanumeric() => return true,
            _ => {}
        }
        false
    })
}

fn friendly_close(code: u16, reason: &str) -> String {
    let r = reason.to_lowercase();
    if r.contains("api key") || r.contains("permission") || r.contains("unauthenticated") {
        return "Gemini didn't accept the API key. Check it in Settings.".into();
    }
    if code == 1011 && (r.contains("quota") || r.contains("resource") || r.contains("429")) {
        return "Gemini's free limit is used up for now. It'll keep trying.".into();
    }
    format!("Gemini closed the connection ({code}{}{reason})", if reason.is_empty() { "" } else { ": " })
}

/// 2, 4, 6 ... seconds between tries, at most 30.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((failures as u64 * 2).min(30))
}

fn sleep_unless(stop: &AtomicBool, d: Duration) {
    let t = Instant::now();
    while t.elapsed() < d && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn noise_is_not_words() {
        assert!(!super::has_words(""));
        assert!(!super::has_words(" <noise> "));
        assert!(!super::has_words("[music] ..."));
        assert!(super::has_words("<noise> hi"));
        assert!(super::has_words("היי"));
    }
    #[test]
    fn notes_dont_ask_for_replies() {
        let (tx, rx) = std::sync::mpsc::channel();
        let live = |text: &str, done: bool| {
            serde_json::json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": text}]}], "turnComplete": done}}).to_string()
        };
        tx.send(live("hi", true)).unwrap();
        tx.send(live("[note] memory", false)).unwrap();
        assert!(super::asks_reply(&rx.recv().unwrap()));
        assert!(!super::asks_reply(&rx.recv().unwrap()));
        assert!(!super::asks_reply(r#"{"realtimeInput":{"audio":{}}}"#));
    }
    #[test]
    fn retries_slow_down() {
        assert_eq!(super::retry_delay(1).as_secs(), 2);
        assert_eq!(super::retry_delay(5).as_secs(), 10);
        assert_eq!(super::retry_delay(100).as_secs(), 30);
    }
    #[test]
    fn mixed_sentences_count_as_hebrew() {
        use super::{Lang, main_lang};
        // mostly-Hebrew sentences that end in English used to get English replies
        assert_eq!(main_lang("מה זה אומר הקיצור הזה במשחק? What is this?"), Some(Lang::Hebrew));
        assert_eq!(main_lang("אז מה ההבדל בין main quest ל-side quest?"), Some(Lang::Hebrew));
        assert_eq!(main_lang("אני עדיין לא כל כך הבנתי באמת מה ההבדל, סורי."), Some(Lang::Hebrew));
        assert_eq!(main_lang("But are you able to read this text?"), Some(Lang::English));
        assert_eq!(main_lang("No worries, think of it like this, ok? בסדר"), Some(Lang::English));
        assert_eq!(main_lang("Ugh."), None);
    }
    #[test]
    fn setup_shape() {
        let s = crate::config::Settings { gemini_voice: "Kore".into(), ..Default::default() };
        let v = super::setup_message(&s, &[]);
        assert_eq!(v["setup"]["model"], "models/gemini-4-live");
        assert_eq!(v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"], "Kore");
        assert!(v["setup"]["contextWindowCompression"]["slidingWindow"].is_object());
    }
}

/// `--livetest "text"`: one text turn without the microphone; prints the transcript and saves
/// the spoken reply to %TEMP%\companion-livetest.wav (nothing is played).
pub fn livetest(s: &Settings, key: &str, text: &str) {
    let t0 = Instant::now();
    let mut ws = match connect(key) {
        Ok(ws) => ws,
        Err(e) => {
            println!("ERROR {e}");
            return;
        }
    };
    println!("connected after {:?}", t0.elapsed());
    if let Err(e) = ws.send(Message::text(setup_message(s, &[]).to_string())) {
        println!("ERROR {e}");
        return;
    }
    let mut audio: Vec<f32> = vec![];
    let mut said = String::new();
    let mut sent = false;
    let mut first_audio = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(e) => {
                println!("ERROR read: {e}");
                break;
            }
        };
        let raw = match msg {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
            Message::Close(f) => {
                println!("CLOSED {:?}", f.map(|f| (u16::from(f.code), f.reason.to_string())));
                break;
            }
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else { continue };
        if v.get("setupComplete").is_some() && !sent {
            println!("setup complete after {:?}", t0.elapsed());
            let _ = ws.send(Message::text(
                json!({"clientContent": {"turns": [{"role": "user", "parts": [{"text": text}]}], "turnComplete": true}}).to_string(),
            ));
            sent = true;
        }
        if v.get("sessionResumptionUpdate").is_some() {
            println!("resumption update: resumable={}", v["sessionResumptionUpdate"]["resumable"]);
        }
        let sc = &v["serverContent"];
        if let Some(t) = sc["outputTranscription"]["text"].as_str() {
            said.push_str(t);
        }
        if let Some(parts) = sc["modelTurn"]["parts"].as_array() {
            for p in parts {
                if let Some(d) = p["inlineData"]["data"].as_str() {
                    first_audio.get_or_insert_with(|| {
                        println!("first audio after {:?} ({})", t0.elapsed(), p["inlineData"]["mimeType"]);
                    });
                    if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(d) {
                        audio.extend(b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0));
                    }
                }
            }
        }
        if sc["turnComplete"].as_bool() == Some(true) {
            break;
        }
    }
    let _ = ws.close(None);
    println!("SAID {}", said.trim());
    println!("audio: {:.1} s", audio.len() as f32 / 24000.0);
    let out = std::env::temp_dir().join("companion-livetest.wav");
    let _ = std::fs::write(&out, crate::voice::wav_bytes(&audio, 24000));
    println!("WROTE {}", out.display());
}
