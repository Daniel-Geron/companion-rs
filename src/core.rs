//! The companion's core, on its own thread so voice and check-ins keep working while the window
//! is minimized: it owns the brain (Claude Code), the microphone, the voice and the hotkeys.
//! The UI reads `Shared` and sends `CoreMsg`s.

use crate::brain::{self, Brain, BrainEvent};
use crate::config::{self, Msg, Role, Settings};
use crate::context::{self, Front};
use crate::gemini::{Live, LiveEvent};
use crate::hotkeys::{self, Hotkeys};
use crate::voice::{self, Rec, Speaker, Stt};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum CoreMsg {
    Brain(u64, BrainEvent),
    Hotkey(i32),
    HotkeyError(String),
    /// Typed message; `look` attaches a screenshot.
    Send { text: String, look: bool },
    /// Mic button / talk hotkey: start listening, or finish and send.
    Talk,
    StopSpeaking,
    CancelListening,
    Settings(Settings),
    ClearChat,
    /// Start a fresh Claude Code process (e.g. after the memory was edited).
    RestartBrain,
    SetupVoice,
    SetupProgress(String, f32),
    SetupDone(Result<(), String>),
    Heard(Result<String, String>),
    Transcribing,
    Hint(String),
    /// Say a sample sentence (Settings "Test voice").
    TestVoice,
    Live(u64, LiveEvent),
    /// Gemini mode: keep sending the screen (eye button).
    ToggleShare,
    /// Gemini mode: (re)connect now, e.g. after a new key was saved.
    Reconnect,
    /// The memory keeper finished: Ok(new memory) or why it couldn't.
    MemoryUpdated(Result<String, String>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Idle,
    Listening,
    Transcribing,
    Thinking,
    Speaking,
    /// Gemini mode: connecting / mic muted.
    Connecting,
    Muted,
}

pub struct Shared {
    pub msgs: Vec<Msg>,
    /// The reply as it streams in.
    pub partial: String,
    pub status: Status,
    /// Mic loudness 0..1 (f32 bits).
    pub level: Arc<AtomicU32>,
    /// A short hint under the input ("Didn't catch that").
    pub hint: Option<(String, Instant)>,
    pub voice_ready: bool,
    pub setup: Option<(String, f32)>,
    /// (share of the 5-hour limit used, resets at)
    pub usage: Option<(f32, i64)>,
    pub hotkey_error: String,
    /// A reply arrived that the user hasn't seen.
    pub unread: bool,
    pub front: String,
    pub demo: bool,
    /// Gemini mode: what they're saying right now, and whether the screen is being shared.
    pub user_partial: String,
    pub sharing: bool,
    /// Gemini mode stopped (bad key etc.); press the mic to try again.
    pub live_stopped: bool,
}

struct Turn {
    raw: String,
    checkin: bool,
    speak: bool,
    spoken_upto: usize,
    sentence_buf: String,
}

struct Queued {
    text: String,
    image: Option<String>,
    checkin: bool,
}

pub struct Core {
    rx: Receiver<CoreMsg>,
    tx: Sender<CoreMsg>,
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    s: Settings,
    brain: Option<Brain>,
    gen_id: u64,
    turn: Option<Turn>,
    queue: VecDeque<Queued>,
    stderr: String,
    stt: Arc<Mutex<Option<Stt>>>,
    rec: Option<(Arc<AtomicBool>, Arc<AtomicBool>)>,
    speaker: Option<Speaker>,
    hotkeys: Option<Hotkeys>,
    front: Option<Front>,
    front_since: Instant,
    last_talk: Instant,
    reach: Reach,
    last_front_check: Instant,
    setting_up: bool,
    demo: bool,
    live: Option<Live>,
    live_gen: u64,
    live_connected: bool,
    live_speaking: bool,
    /// Don't reconnect on our own after a fatal error.
    live_stopped: bool,
    /// A screenshot was already sent for the turn they're speaking.
    live_looked: bool,
    /// When they last asked it to look, so follow-ups ("and here?") get a fresh screenshot.
    last_look: Option<Instant>,
    /// The memory keeper is running / last tried.
    memory_busy: bool,
    memory_tried: Option<Instant>,
    live_restart_after_clear: bool,
    /// The app Gemini was last told they're in (and when), so it knows without a screenshot.
    told_app: Option<(String, Instant)>,
}

pub fn start(ctx: egui::Context, demo: bool) -> (Arc<Mutex<Shared>>, Sender<CoreMsg>) {
    let s = Settings::load();
    let (tx, rx) = channel();
    let shared = Arc::new(Mutex::new(Shared {
        msgs: config::load_history(),
        partial: String::new(),
        status: Status::Idle,
        level: Arc::new(AtomicU32::new(0)),
        hint: None,
        voice_ready: voice::ready(&s),
        setup: None,
        usage: None,
        hotkey_error: String::new(),
        unread: false,
        front: String::new(),
        demo,
        user_partial: String::new(),
        sharing: false,
        live_stopped: false,
    }));
    // demo mode runs next to the real app, which already owns the hotkeys
    let hk = (!demo).then(|| Hotkeys::start(s.talk_hotkey.clone(), s.show_hotkey.clone(), tx.clone()));
    let mut core = Core {
        rx,
        tx: tx.clone(),
        shared: shared.clone(),
        ctx,
        s,
        brain: None,
        gen_id: 0,
        turn: None,
        queue: VecDeque::new(),
        stderr: String::new(),
        stt: Arc::new(Mutex::new(None)),
        rec: None,
        speaker: None,
        hotkeys: hk,
        front: None,
        front_since: Instant::now(),
        last_talk: Instant::now(),
        reach: Reach::new(),
        last_front_check: Instant::now() - Duration::from_secs(5),
        setting_up: false,
        demo,
        live: None,
        live_gen: 0,
        live_connected: false,
        live_speaking: false,
        live_stopped: false,
        live_looked: false,
        last_look: None,
        memory_busy: false,
        memory_tried: None,
        live_restart_after_clear: false,
        told_app: None,
    };
    std::thread::spawn(move || {
        core.start_live();
        core.run()
    });
    (shared, tx)
}

impl Core {
    fn run(&mut self) {
        loop {
            match self.rx.recv_timeout(Duration::from_millis(250)) {
                Ok(m) => self.handle(m),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            self.tick();
        }
    }

    fn sh(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    fn repaint(&self) {
        self.ctx.request_repaint();
    }

    fn hint(&self, t: &str) {
        self.sh().hint = Some((t.to_string(), Instant::now()));
        self.repaint();
    }

    fn note(&self, t: &str) {
        let mut sh = self.sh();
        sh.msgs.push(Msg::new(Role::Note, t));
        config::save_history(&sh.msgs);
        drop(sh);
        self.repaint();
    }

    fn handle(&mut self, m: CoreMsg) {
        match m {
            CoreMsg::Send { text, look } if self.s.gemini() => self.live_says(text, look),
            CoreMsg::Send { text, look } => self.user_says(text, look, false),
            CoreMsg::Live(g, ev) if g == self.live_gen => self.live_event(ev),
            CoreMsg::Live(..) => {}
            CoreMsg::Reconnect => {
                self.stop_live();
                self.live_stopped = false;
                self.start_live();
            }
            CoreMsg::ToggleShare => {
                if let Some(l) = &self.live {
                    let on = !l.sharing.load(Ordering::SeqCst);
                    l.sharing.store(on, Ordering::SeqCst);
                    if on {
                        l.look();
                    }
                    self.sh().sharing = on;
                    self.repaint();
                }
            }
            CoreMsg::MemoryUpdated(r) => {
                self.memory_busy = false;
                match r {
                    Ok(mem) => {
                        // a call in progress learns it now; new sessions read it from the prompt
                        if let Some(l) = &self.live {
                            l.send_note(&format!(
                                "[note from the app, not from them: your memory of them was just updated. Use it naturally, don't mention this note.]\n{mem}"
                            ));
                        }
                    }
                    Err(e) => eprintln!("memory: {e}"),
                }
            }
            CoreMsg::Talk => self.talk(),
            CoreMsg::Hotkey(hotkeys::TALK) => self.talk(),
            CoreMsg::Hotkey(hotkeys::SHOW) => context::toggle_own_window(),
            CoreMsg::Hotkey(_) => {}
            CoreMsg::HotkeyError(e) => {
                self.sh().hotkey_error = e;
                self.repaint();
            }
            CoreMsg::StopSpeaking => {
                if let Some(l) = &self.live {
                    l.stop_speaking();
                }
                if let Some(sp) = &self.speaker {
                    sp.stop();
                }
                if let Some(t) = &mut self.turn {
                    t.speak = false;
                }
            }
            CoreMsg::CancelListening => {
                if let Some((_, cancel)) = &self.rec {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            CoreMsg::Settings(s) => self.apply_settings(s),
            CoreMsg::ClearChat => {
                self.brain = None;
                self.turn = None;
                self.queue.clear();
                // a call in progress would still remember it all: start it fresh
                if self.live.is_some() {
                    self.stop_live();
                    self.live_stopped = false;
                    self.live_restart_after_clear = true;
                }
                let mut sh = self.sh();
                sh.msgs.clear();
                sh.partial.clear();
                config::save_history(&sh.msgs);
                drop(sh);
                if std::mem::take(&mut self.live_restart_after_clear) {
                    self.start_live();
                }
                self.repaint();
            }
            CoreMsg::RestartBrain => {
                if self.turn.is_none() {
                    self.brain = None;
                }
                // they edited the memory: a call in progress learns it now
                if let Some(l) = &self.live {
                    let mem = config::load_memory();
                    l.send_note(&format!(
                        "[note from the app, not from them: they just edited what you remember about them. This is the whole list now; forget anything that isn't on it. Don't mention this note.]\n{mem}"
                    ));
                }
            }
            CoreMsg::SetupVoice => self.setup_voice(),
            CoreMsg::SetupProgress(what, f) => {
                self.sh().setup = Some((what, f));
                self.repaint();
            }
            CoreMsg::SetupDone(r) => {
                self.setting_up = false;
                let ready = voice::ready(&self.s);
                let mut sh = self.sh();
                sh.setup = None;
                sh.voice_ready = ready;
                drop(sh);
                match r {
                    Ok(()) => self.hint("Voice is ready! Press the mic or your talk hotkey and start talking."),
                    Err(e) => self.note(&format!("Voice setup didn't finish: {e}")),
                }
            }
            CoreMsg::Hint(h) => self.hint(&h),
            CoreMsg::TestVoice if self.s.gemini() => {
                let played = self.live.as_ref().is_some_and(|l| l.replay_last());
                if !played {
                    self.hint("Talk with it for a moment first: this replays its last reply with your settings.");
                }
            }
            CoreMsg::TestVoice => {
                let hebrew = self.s.hebrew();
                let sp = self.speaker();
                sp.stop();
                sp.say("Hey! This is how I sound. Want to hang out for a bit?");
                if hebrew {
                    sp.say("ואני יכול לדבר גם בעברית. מה נעשה היום?");
                }
            }
            CoreMsg::Transcribing => {
                self.sh().status = Status::Transcribing;
                self.repaint();
            }
            CoreMsg::Heard(r) => {
                self.rec = None;
                match r {
                    Ok(t) if !t.trim().is_empty() => {
                        let look = context::wants_look(&t);
                        self.user_says(t, look, true);
                    }
                    Ok(_) => self.hint("I didn't catch that. Try again?"),
                    Err(e) => self.hint(&e),
                }
                self.sh().level.store(0, Ordering::Relaxed);
            }
            CoreMsg::Brain(g, ev) if g == self.gen_id => self.brain_event(ev),
            CoreMsg::Brain(..) => {}
        }
    }

    fn apply_settings(&mut self, s: Settings) {
        let restart = s.name != self.s.name
            || s.user_name != self.s.user_name
            || s.about_you != self.s.about_you
            || s.personality_text() != self.s.personality_text()
            || s.model != self.s.model
            || s.claude_path != self.s.claude_path;
        if restart && self.turn.is_none() {
            self.brain = None;
        }
        if let Some(h) = &self.hotkeys {
            if s.talk_hotkey != self.s.talk_hotkey || s.show_hotkey != self.s.show_hotkey {
                h.update(&s.talk_hotkey, &s.show_hotkey);
            }
        }
        if let Some(sp) = &self.speaker {
            sp.update(&s);
        }
        let live_restart = s.engine != self.s.engine
            || s.gemini_voice != self.s.gemini_voice
            || s.languages != self.s.languages
            || s.headphones != self.s.headphones
            || s.silence_secs != self.s.silence_secs
            || s.name != self.s.name
            || s.user_name != self.s.user_name
            || s.about_you != self.s.about_you
            || s.personality_text() != self.s.personality_text();
        if let Some(l) = &self.live {
            l.set_voice(&s);
        }
        let files_changed = !s.gemini() && (s.voice != self.s.voice || s.languages != self.s.languages);
        s.save();
        self.s = s;
        let ready = voice::ready(&self.s);
        self.sh().voice_ready = ready;
        if live_restart || !self.s.gemini() {
            self.stop_live();
            self.live_stopped = false;
        }
        self.start_live();
        if files_changed && !ready {
            // they picked something that isn't downloaded yet: fetch it now
            self.setup_voice();
        }
        self.repaint();
    }

    fn setup_voice(&mut self) {
        if self.setting_up {
            return;
        }
        self.setting_up = true;
        let s = self.s.clone();
        let tx = self.tx.clone();
        self.sh().setup = Some(("Starting download".into(), 0.0));
        std::thread::spawn(move || {
            let t2 = tx.clone();
            let r = voice::setup(&s, &mut |what, f| {
                let _ = t2.send(CoreMsg::SetupProgress(what.to_string(), f));
            });
            let _ = tx.send(CoreMsg::SetupDone(r));
        });
        self.repaint();
    }

    fn speaker(&mut self) -> &Speaker {
        if self.speaker.is_none() {
            let tx = self.tx.clone();
            let sp = Speaker::new(self.s.clone(), Box::new(move |h| {
                let _ = tx.send(CoreMsg::Hint(h));
            }));
            sp.update(&self.s);
            self.speaker = Some(sp);
        }
        self.speaker.as_ref().unwrap()
    }

    fn talk(&mut self) {
        if self.s.gemini() {
            match &self.live {
                Some(l) => {
                    // while it's talking, the button just stops it; otherwise mute / unmute
                    if l.speaking() {
                        l.stop_speaking();
                    } else {
                        let m = !l.muted.load(Ordering::SeqCst);
                        l.muted.store(m, Ordering::SeqCst);
                        self.hint(if m { "Mic muted." } else { "Listening again." });
                    }
                }
                None => {
                    self.live_stopped = false;
                    self.start_live();
                }
            }
            return;
        }
        if let Some((stop, _)) = &self.rec {
            stop.store(true, Ordering::SeqCst);
            return;
        }
        // talking over it: stop speaking first
        if let Some(sp) = &self.speaker {
            sp.stop();
        }
        if let Some(t) = &mut self.turn {
            t.speak = false;
        }
        if !voice::stt_ready(&self.s) {
            self.hint("Voice isn't set up yet: press \"Set up voice\" first.");
            return;
        }
        let rec = Rec::new();
        let level = self.sh().level.clone();
        let rec = Rec { level, ..rec };
        self.rec = Some((rec.stop.clone(), rec.cancel.clone()));
        self.sh().status = Status::Listening;
        self.repaint();
        let tx = self.tx.clone();
        let stt = self.stt.clone();
        let silence = self.s.silence_secs.clamp(0.6, 4.0);
        let ctx = self.ctx.clone();
        let settings = self.s.clone();
        std::thread::spawn(move || {
            // start the recognizer while they talk, so it's warm when they stop
            let warm = {
                let stt = stt.clone();
                std::thread::spawn(move || {
                    let mut g = stt.lock().unwrap();
                    if g.as_mut().is_none_or(|s| !s.alive() || s.hebrew != settings.hebrew()) {
                        *g = None;
                        *g = Stt::start(&settings).map_err(|e| eprintln!("{e}")).ok();
                    }
                })
            };
            let r = voice::record(&rec, silence);
            ctx.request_repaint();
            let r = r.and_then(|samples| {
                if samples.len() < 16000 / 4 {
                    return Ok(String::new());
                }
                let _ = tx.send(CoreMsg::Transcribing);
                let _ = warm.join();
                let g = stt.lock().unwrap();
                match g.as_ref() {
                    Some(s) => s.transcribe(&samples),
                    None => Err("Speech recognition couldn't start.".into()),
                }
            });
            let _ = tx.send(CoreMsg::Heard(r));
        });
    }

    fn user_says(&mut self, text: String, look: bool, voice: bool) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.last_talk = Instant::now();
        self.refresh_front();
        let image = if look { context::screenshot(self.front.as_ref().map_or(0, |f| f.hwnd)) } else { None };
        let mut prompt = String::new();
        if self.s.share_app {
            if let Some(f) = &self.front {
                prompt.push_str(&format!("[Now: {}]\n", f.describe()));
            }
        }
        if voice {
            prompt.push_str("[voice] ");
        }
        prompt.push_str(&text);
        let mut m = Msg::new(Role::User, text);
        m.voice = voice;
        m.looked = image.is_some();
        // the brain is started from the history *before* this message
        self.ensure_brain();
        let mut sh = self.sh();
        sh.msgs.push(m);
        config::save_history(&sh.msgs);
        drop(sh);
        self.queue.push_back(Queued { text: prompt, image, checkin: false });
        self.pump();
        self.repaint();
    }

    fn ensure_brain(&mut self) {
        if self.demo {
            return;
        }
        if self.brain.as_mut().is_some_and(|b| b.alive()) {
            return;
        }
        self.gen_id += 1;
        self.stderr.clear();
        let history = self.sh().msgs.clone();
        match Brain::start(&self.s, &history, self.gen_id, self.tx.clone()) {
            Ok(b) => self.brain = Some(b),
            Err(e) => {
                self.brain = None;
                self.note(&e);
            }
        }
    }

    /// Sends the next queued message if nothing is in flight.
    fn pump(&mut self) {
        if self.turn.is_some() {
            return;
        }
        let Some(q) = self.queue.pop_front() else { return };
        let speak = self.s.speak_replies && voice::tts_ready(&self.s) && (!q.checkin || self.s.speak_checkins);
        self.turn = Some(Turn { raw: String::new(), checkin: q.checkin, speak, spoken_upto: 0, sentence_buf: String::new() });
        self.sh().status = Status::Thinking;
        if self.demo {
            crate::demo::reply(&q.text, self.gen_id, self.tx.clone());
            return;
        }
        self.ensure_brain();
        let r = match self.brain.as_mut() {
            Some(b) => b.send(&q.text, q.image.as_deref()),
            None => Err(String::new()),
        };
        if let Err(e) = r {
            self.turn = None;
            self.brain = None;
            self.sh().status = Status::Idle;
            if !e.is_empty() {
                self.note(&e);
            }
        }
    }

    fn brain_event(&mut self, ev: BrainEvent) {
        match ev {
            BrainEvent::Delta(d) => {
                let Some(t) = &mut self.turn else { return };
                t.raw.push_str(&d);
                let visible = visible_part(&t.raw);
                let mut sentences = vec![];
                if t.speak && !t.checkin && visible.len() > t.spoken_upto {
                    t.sentence_buf.push_str(&visible[t.spoken_upto..]);
                    t.spoken_upto = visible.len();
                    sentences = voice::take_sentences(&mut t.sentence_buf, false);
                }
                let checkin = t.checkin;
                if !checkin {
                    self.sh().partial = visible;
                }
                for s in sentences {
                    self.speaker().say(&s);
                }
                self.repaint();
            }
            BrainEvent::Done(full) => {
                let Some(mut t) = self.turn.take() else { return };
                if full.len() > t.raw.len() {
                    t.raw = full;
                }
                let (shown, facts) = brain::split_memory(&t.raw);
                config::remember(&facts);
                let skip = shown.trim().trim_end_matches('.').eq_ignore_ascii_case("skip") || shown.trim().is_empty();
                if !(t.checkin && skip) && !shown.trim().is_empty() {
                    if t.speak {
                        if t.checkin {
                            self.speaker().say(&shown);
                        } else {
                            // whatever is left after the last full sentence
                            if shown.len() > t.spoken_upto && shown.is_char_boundary(t.spoken_upto) {
                                t.sentence_buf.push_str(&shown[t.spoken_upto..]);
                            }
                            for s in voice::take_sentences(&mut t.sentence_buf, true) {
                                self.speaker().say(&s);
                            }
                        }
                    }
                    let mut m = Msg::new(Role::Buddy, shown);
                    m.checkin = t.checkin;
                    let mut sh = self.sh();
                    sh.msgs.push(m);
                    sh.unread = true;
                    config::save_history(&sh.msgs);
                }
                self.last_talk = Instant::now();
                self.sh().partial.clear();
                // a fresh process now and then keeps each reply quick (history carries over)
                if self.brain.as_ref().is_some_and(|b| b.turns >= 60) {
                    self.brain = None;
                }
                self.pump();
                self.repaint();
            }
            BrainEvent::Error(e) => {
                self.note(&e);
            }
            BrainEvent::Stderr(e) => {
                self.stderr = e;
            }
            BrainEvent::Usage(u, r) => {
                self.sh().usage = Some((u, r));
                self.repaint();
            }
        }
    }

    // -------------------------------------------------------------- Gemini Live

    fn start_live(&mut self) {
        if !self.s.gemini() || self.demo || self.live.is_some() || self.live_stopped {
            return;
        }
        let Some(key) = crate::gemini::load_key() else {
            self.sh().live_stopped = true;
            self.repaint();
            return;
        };
        if let Some(sp) = &self.speaker {
            sp.stop();
        }
        self.live_gen += 1;
        let gen_id = self.live_gen;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let history = self.sh().msgs.clone();
        let level = self.sh().level.clone();
        self.live = Some(Live::start(&self.s, key, &history, level, Box::new(move |ev| {
            let _ = tx.send(CoreMsg::Live(gen_id, ev));
            ctx.request_repaint();
        })));
        self.live_connected = false;
        self.live_speaking = false;
        self.told_app = None;
        let mut sh = self.sh();
        sh.live_stopped = false;
        sh.sharing = false;
        drop(sh);
        self.repaint();
    }

    fn stop_live(&mut self) {
        if self.live.take().is_some() {
            self.live_gen += 1;
            self.live_connected = false;
            self.live_speaking = false;
            let mut sh = self.sh();
            sh.sharing = false;
            sh.user_partial.clear();
            sh.partial.clear();
        }
    }

    fn live_says(&mut self, text: String, look: bool) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.live.is_none() {
            self.live_stopped = false;
            self.start_live();
        }
        let Some(l) = &self.live else {
            self.hint("Gemini isn't set up yet: add your API key in Settings.");
            return;
        };
        if look {
            l.look();
        }
        l.send_text(&text);
        self.last_talk = Instant::now();
        let mut m = Msg::new(Role::User, text);
        m.looked = look;
        let mut sh = self.sh();
        sh.msgs.push(m);
        config::save_history(&sh.msgs);
        drop(sh);
        self.repaint();
    }

    fn live_event(&mut self, ev: LiveEvent) {
        match ev {
            LiveEvent::Connecting => self.live_connected = false,
            LiveEvent::Connected => self.live_connected = true,
            LiveEvent::UserPartial(t) => {
                let follow_up = self.last_look.is_some_and(|w| w.elapsed() < Duration::from_secs(120)) && context::points_at(&t);
                if !self.live_looked && (context::wants_look(&t) || follow_up) {
                    self.last_look = Some(Instant::now());
                    if let Some(l) = &self.live {
                        if !l.sharing.load(Ordering::SeqCst) {
                            l.look();
                        }
                    }
                    self.live_looked = true;
                }
                self.sh().user_partial = t;
            }
            LiveEvent::ModelPartial(t) => self.sh().partial = t,
            LiveEvent::Speaking(b) => self.live_speaking = b,
            LiveEvent::Remember(f) => config::remember(&[f]),
            LiveEvent::TurnDone(user, model, interrupted) => {
                let reach_reply = user.is_empty() && !model.is_empty() && std::mem::take(&mut self.reach.live_pending);
                let sharing = self.live.as_ref().is_some_and(|l| l.sharing.load(Ordering::SeqCst));
                let mut sh = self.sh();
                if !user.is_empty() {
                    let mut m = Msg::new(Role::User, user);
                    m.voice = true;
                    m.looked = self.live_looked || sharing;
                    sh.msgs.push(m);
                }
                if !model.is_empty() {
                    let text = if interrupted { format!("{model}\u{2026}") } else { model };
                    let mut m = Msg::new(Role::Buddy, text);
                    m.checkin = reach_reply;
                    sh.msgs.push(m);
                    sh.unread = true;
                }
                sh.partial.clear();
                sh.user_partial.clear();
                config::save_history(&sh.msgs);
                drop(sh);
                self.live_looked = false;
                self.last_talk = Instant::now();
            }
            LiveEvent::Error(e, fatal) => {
                if fatal {
                    self.stop_live();
                    self.live_stopped = true;
                    self.sh().live_stopped = true;
                    self.note(&format!("{e} Press the mic to try again."));
                } else {
                    self.hint(&e);
                }
            }
        }
        self.repaint();
    }

    fn refresh_front(&mut self) {
        self.last_front_check = Instant::now();
        if let Some(f) = context::foreground() {
            if self.front.as_ref().is_none_or(|o| o.exe != f.exe || o.title != f.title) {
                if self.front.as_ref().is_none_or(|o| o.exe != f.exe) {
                    self.front_since = Instant::now();
                }
                let d = f.describe();
                self.front = Some(f);
                self.sh().front = d;
            }
        }
    }

    fn tick(&mut self) {
        if self.last_front_check.elapsed() > Duration::from_secs(2) {
            self.refresh_front();
        }
        // the brain quit in the middle of a reply
        if self.turn.is_some() && !self.demo && self.brain.as_mut().is_none_or(|b| !b.alive()) {
            std::thread::sleep(Duration::from_millis(300));
            while let Ok(m) = self.rx.try_recv() {
                self.handle(m);
            }
            if self.turn.is_some() {
                self.turn = None;
                self.brain = None;
                self.sh().partial.clear();
                let why = friendly_error(&self.stderr);
                self.note(&why);
                self.pump();
            }
        }
        let speaking = self.speaker.as_ref().is_some_and(|s| s.speaking());
        let status = if let Some(st) = self.demo.then(crate::demo::fake_status).flatten() {
            self.sh().level.store(0.5f32.to_bits(), Ordering::Relaxed);
            st
        } else if self.s.gemini() && !self.demo {
            match &self.live {
                None => Status::Idle,
                Some(_) if !self.live_connected => Status::Connecting,
                Some(l) if self.live_speaking || l.speaking() => Status::Speaking,
                Some(l) if l.muted.load(Ordering::SeqCst) => Status::Muted,
                Some(_) => Status::Listening,
            }
        } else if self.rec.is_some() {
            let cur = self.sh().status;
            if cur == Status::Transcribing { Status::Transcribing } else { Status::Listening }
        } else if speaking {
            Status::Speaking
        } else if self.turn.is_some() {
            Status::Thinking
        } else {
            Status::Idle
        };
        let mut sh = self.sh();
        let changed = sh.status != status;
        sh.status = status;
        drop(sh);
        if changed {
            self.repaint();
        }
        self.maybe_reach_out(status);
        self.maybe_update_memory(status);
        self.maybe_tell_app();
    }

    /// In a call, Gemini only knows what's on screen when it gets a picture. Like Claude mode's
    /// [Now: ...] line, this quietly tells it when they settle into another app (no reply).
    fn maybe_tell_app(&mut self) {
        if !self.s.share_app || !self.live_connected || self.front_since.elapsed() < Duration::from_secs(20) {
            return;
        }
        let Some(l) = &self.live else { return };
        let Some(f) = &self.front else { return };
        let exe = f.exe.to_lowercase();
        if exe.is_empty() || boring_app(&exe) || self.told_app.as_ref().is_some_and(|(e, _)| *e == exe) {
            return;
        }
        // not more than once a minute, however often they switch
        if self.told_app.as_ref().is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        l.send_note(&format!("[note from the app, not from them: they're now in {}. No need to react to this.]", f.describe()));
        self.told_app = Some((exe, Instant::now()));
    }

    /// After a few quiet minutes, reads the new conversation into memory (with Gemini if there's
    /// a key, otherwise Claude Code). At most once every 10 minutes.
    fn maybe_update_memory(&mut self, status: Status) {
        if self.demo || self.memory_busy || self.last_talk.elapsed() < Duration::from_secs(180) {
            return;
        }
        if matches!(status, Status::Speaking | Status::Thinking | Status::Transcribing) || !self.sh().user_partial.is_empty() {
            return;
        }
        if self.memory_tried.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
            return;
        }
        let msgs = self.sh().msgs.clone();
        if !crate::memory::due(&msgs) {
            return;
        }
        let Some(writer) = crate::memory::Writer::pick(&self.s) else { return };
        self.memory_busy = true;
        self.memory_tried = Some(Instant::now());
        let (s, tx) = (self.s.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let r = crate::memory::update(&s, &writer, &msgs, false).map(|m| m.unwrap_or_default());
            let _ = tx.send(CoreMsg::MemoryUpdated(r));
        });
    }

    /// Starts talking on its own now and then, like a friend in the same room: a follow-up
    /// thought after they go quiet, a reaction when they open something new, a break nudge after
    /// hours on one thing, or just something to say after a long quiet stretch. Timings are
    /// randomized so it never feels like a timer.
    fn maybe_reach_out(&mut self, status: Status) {
        let level = self.s.reach_out;
        if level == 0 || self.demo || !self.queue.is_empty() || self.turn.is_some() {
            return;
        }
        let msgs_len = self.sh().msgs.len();
        if self.reach.seen_len == usize::MAX {
            // history from before this launch: nothing to follow up on
            self.reach.seen_len = msgs_len;
        } else if msgs_len != self.reach.seen_len {
            self.reach.seen_len = msgs_len;
            let last = self.sh().msgs.last().map(|m| (m.role, m.checkin, m.text.trim_end().ends_with('?')));
            match last {
                Some((Role::User, ..)) => {
                    self.reach.follow_at = None;
                    self.reach.lull = self.reach.roll_lull(level);
                }
                // their friend just said something (not a question they still owe an answer to):
                // maybe add to it if they go quiet
                Some((Role::Buddy, false, false)) => {
                    let (chance, lo, hi) = if level >= 2 { (0.55, 30, 75) } else { (0.3, 45, 100) };
                    self.reach.follow_at = (self.reach.rand() < chance).then(|| Duration::from_secs(self.reach.between(lo, hi)));
                }
                _ => self.reach.follow_at = None,
            }
        }

        let gemini = self.s.gemini();
        let idle = match status {
            Status::Idle => !gemini,
            Status::Listening => gemini && self.sh().user_partial.is_empty(),
            _ => false,
        };
        if !idle {
            return;
        }
        if gemini && !self.live.as_ref().is_some_and(|l| self.live_connected && !l.muted.load(Ordering::SeqCst)) {
            return;
        }
        // away from the PC: don't talk to an empty room (a game controller doesn't count as
        // input to Windows, so this is generous)
        if idle_secs() > 10 * 60 {
            return;
        }
        let quiet = self.last_talk.elapsed();
        let since_reach = self.reach.last.map_or(Duration::MAX, |t| t.elapsed());
        let min_gap = Duration::from_secs(if level >= 2 { 3 * 60 } else { 8 * 60 });

        let front = self.front.as_ref().map(|f| f.describe()).unwrap_or_else(|| "unknown".into());
        let exe = self.front.as_ref().map(|f| f.exe.to_lowercase()).unwrap_or_default();
        let in_app = self.front_since.elapsed();
        let in_mins = in_app.as_secs() / 60;

        let mut reason = None;
        if let Some(at) = self.reach.follow_at {
            if quiet >= at && since_reach > Duration::from_secs(90) {
                self.reach.follow_at = None;
                reason = Some("They went quiet after your last reply. If you've got something to add (a follow-up thought, a \
related question, a joke), say it; otherwise bring up something else."
                    .to_string());
            }
        }
        if reason.is_none() && since_reach >= min_gap && quiet > Duration::from_secs(60) {
            if self.reach.stretch_for != Some(self.front_since) && in_app >= Duration::from_secs(if level >= 2 { 60 } else { 100 } * 60) {
                self.reach.stretch_for = Some(self.front_since);
                reason = Some(format!("They've been in the same app for about {in_mins} minutes straight."));
            } else if self.s.share_app
                && !exe.is_empty()
                && !boring_app(&exe)
                && in_app >= Duration::from_secs(90)
                && in_app < Duration::from_secs(10 * 60)
                && self.reach.app_for != Some(self.front_since)
            {
                self.reach.app_for = Some(self.front_since);
                let fresh = self.reach.apps.get(&exe).is_none_or(|t| t.elapsed() > Duration::from_secs(3 * 3600));
                if fresh {
                    self.reach.apps.insert(exe.clone(), Instant::now());
                    if self.reach.rand() < if level >= 2 { 0.8 } else { 0.45 } {
                        reason = Some(format!("They just opened {front}."));
                    }
                }
            } else if quiet >= self.reach.lull {
                reason = Some(format!("It's been quiet for about {} minutes.", quiet.as_secs() / 60));
            }
        }
        let Some(reason) = reason else { return };
        self.reach.last = Some(Instant::now());
        self.reach.lull = self.reach.roll_lull(level);
        self.last_talk = Instant::now();

        let now = chrono::Local::now().format("%A %H:%M");
        let place = if self.s.share_app { format!(" They're in: {front} (for about {in_mins} minutes).") } else { String::new() };
        let text = format!("[check-in] {reason}{place} It's {now} for them.");
        if gemini {
            if let Some(l) = &self.live {
                self.reach.live_pending = true;
                l.send_text(&text);
            }
            return;
        }
        self.ensure_brain();
        self.queue.push_back(Queued { text, image: None, checkin: true });
        self.pump();
    }
}

/// What `maybe_reach_out` remembers between ticks.
struct Reach {
    last: Option<Instant>,
    /// how long a quiet stretch has to be before it says something
    lull: Duration,
    /// after its own reply: maybe add something if they stay quiet this long
    follow_at: Option<Duration>,
    seen_len: usize,
    /// the app stretch (by its start time) it already reacted to / nudged about
    app_for: Option<Instant>,
    stretch_for: Option<Instant>,
    /// apps it reacted to lately, so it doesn't comment on the same game every time
    apps: HashMap<String, Instant>,
    live_pending: bool,
    seed: u64,
}

impl Reach {
    fn new() -> Reach {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
        let mut r = Reach {
            last: None,
            lull: Duration::MAX,
            follow_at: None,
            seen_len: usize::MAX,
            app_for: None,
            stretch_for: None,
            apps: HashMap::new(),
            live_pending: false,
            seed,
        };
        r.lull = r.roll_lull(1);
        r
    }
    /// 0..1
    fn rand(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }
    fn between(&mut self, lo: u64, hi: u64) -> u64 {
        lo + (self.rand() * (hi - lo) as f64) as u64
    }
    fn roll_lull(&mut self, level: u8) -> Duration {
        let (lo, hi) = if level >= 2 { (5, 12) } else { (15, 35) };
        Duration::from_secs(self.between(lo * 60, hi * 60))
    }
}

/// Windows and tools not worth reacting to when they come to the front.
fn boring_app(exe: &str) -> bool {
    const SKIP: &[&str] = &[
        "explorer.exe", "companion.exe", "searchhost.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe",
        "lockapp.exe", "taskmgr.exe", "applicationframehost.exe", "systemsettings.exe", "textinputhost.exe",
        "rundll32.exe", "dllhost.exe", "consent.exe", "openwith.exe", "pickerhost.exe", "snippingtool.exe",
        "screenclippinghost.exe", "steamwebhelper.exe",
    ];
    SKIP.contains(&exe)
}

/// The reply without a `<remember>` tag (or the start of one) at the end.
fn visible_part(raw: &str) -> String {
    let cut = raw.find("<remember>").unwrap_or(raw.len());
    let mut s = &raw[..cut];
    // hide a tag that's still arriving ("<", "<rem", ...)
    if let Some(i) = s.rfind('<') {
        if "<remember>".starts_with(&s[i..]) {
            s = &s[..i];
        }
    }
    s.trim_end().to_string()
}

fn friendly_error(stderr: &str) -> String {
    let l = stderr.to_lowercase();
    if l.contains("login") || l.contains("log in") || l.contains("auth") || l.contains("api key") {
        "I couldn't sign in to Claude. Open a terminal, run `claude` once and sign in with your Claude account, then try again.".into()
    } else if stderr.trim().is_empty() {
        "Lost the connection to Claude for a moment. Say that again?".into()
    } else {
        let short: String = stderr.lines().last().unwrap_or("").chars().take(200).collect();
        format!("Claude Code stopped: {short}")
    }
}

fn idle_secs() -> u64 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    unsafe {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if GetLastInputInfo(&mut li) == 0 {
            return 0;
        }
        let now = windows_sys::Win32::System::SystemInformation::GetTickCount();
        (now.wrapping_sub(li.dwTime) / 1000) as u64
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn visible() {
        assert_eq!(super::visible_part("Nice one! <rem"), "Nice one!");
        assert_eq!(super::visible_part("Nice one! <remember>x</remember>"), "Nice one!");
        assert_eq!(super::visible_part("a < b"), "a < b");
    }
    #[test]
    fn reach_timings_vary() {
        let mut r = super::Reach::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            let a = r.roll_lull(1).as_secs();
            assert!((15 * 60..35 * 60).contains(&a));
            let b = r.roll_lull(2).as_secs();
            assert!((5 * 60..12 * 60).contains(&b));
            let x = r.rand();
            assert!((0.0..1.0).contains(&x));
            seen.insert(a / 60);
        }
        assert!(seen.len() > 10, "lulls should spread out, got {seen:?}");
        assert!(super::boring_app("explorer.exe") && !super::boring_app("hellmaiden.exe"));
    }
}
