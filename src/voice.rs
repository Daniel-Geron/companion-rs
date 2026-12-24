//! Voice, all running locally and free: whisper.cpp (speech to text) and Piper (text to
//! speech), downloaded once into %APPDATA%\companion-rs\voice. The microphone and speakers go
//! through cpal (WASAPI).

use crate::config::{self, Settings};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WHISPER_ZIP: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const WHISPER_GPU_ZIP: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip";
const WHISPER_MODEL_EN: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin";
const WHISPER_MODEL_MULTI: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";
const PIPER_ZIP: &str = "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip";

// ------------------------------------------------------------------ files

pub fn dir() -> PathBuf {
    config::data_dir().join("voice")
}
/// English only: the small English model on the processor. Hebrew + English: the multilingual
/// large-v3-turbo model on the graphics card (CUDA), since it's far too slow on the processor.
fn whisper_exe(s: &Settings) -> PathBuf {
    dir().join(if s.hebrew() { "whisper-gpu" } else { "whisper" }).join("whisper-server.exe")
}
fn whisper_model(s: &Settings) -> PathBuf {
    dir().join(if s.hebrew() { "ggml-large-v3-turbo-q5_0.bin" } else { "ggml-base.en.bin" })
}
fn piper_exe() -> PathBuf {
    dir().join("piper").join("piper.exe")
}
fn voice_model(id: &str) -> PathBuf {
    dir().join("voices").join(format!("{id}.onnx"))
}

fn voice_url(id: &str, ext: &str) -> String {
    // en_US-lessac-medium -> en/en_US/lessac/medium/en_US-lessac-medium.onnx
    let mut parts = id.splitn(3, '-');
    let (loc, name, q) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let lang = loc.split('_').next().unwrap_or("en");
    format!("https://huggingface.co/rhasspy/piper-voices/resolve/main/{lang}/{loc}/{name}/{q}/{id}.{ext}")
}

pub fn stt_ready(s: &Settings) -> bool {
    whisper_exe(s).is_file() && whisper_model(s).is_file()
}
fn piper_ready(s: &Settings) -> bool {
    piper_exe().is_file() && voice_model(&s.voice).is_file() && voice_model(&s.voice).with_extension("onnx.json").is_file()
}
/// Azure is set up and chosen.
pub fn azure_ready(s: &Settings) -> bool {
    s.natural_voice && !s.azure_region.trim().is_empty() && crate::azure::load_key().is_some()
}
/// Something can speak the replies.
pub fn tts_ready(s: &Settings) -> bool {
    piper_ready(s) || azure_ready(s)
}
/// Everything downloadable is downloaded.
pub fn ready(s: &Settings) -> bool {
    stt_ready(s) && piper_ready(s)
}

/// Downloads whatever is missing. `progress(what, fraction)`.
pub fn setup(s: &Settings, progress: &mut dyn FnMut(&str, f32)) -> Result<(), String> {
    let d = dir();
    std::fs::create_dir_all(d.join("voices")).map_err(|e| e.to_string())?;
    let exe = whisper_exe(s);
    if !exe.is_file() {
        let (url, what) = if s.hebrew() {
            (WHISPER_GPU_ZIP, "Downloading speech recognition for your graphics card (big, once)")
        } else {
            (WHISPER_ZIP, "Downloading speech recognition")
        };
        let zip = d.join("whisper.zip");
        download(url, &zip, &mut |f| progress(what, f))?;
        progress("Unpacking", 1.0);
        extract(&zip, exe.parent().unwrap(), |name| {
            let file = name.rsplit('/').next().unwrap_or("");
            name.starts_with("Release/")
                && (file == "whisper-server.exe" || file.ends_with(".dll"))
                && !file.starts_with("parakeet")
                && !file.starts_with("nvblas")
                && file != "llama.dll"
        }, true)?;
        let _ = std::fs::remove_file(&zip);
    }
    if !whisper_model(s).is_file() {
        let (url, what) = if s.hebrew() {
            (WHISPER_MODEL_MULTI, "Downloading the Hebrew + English speech model")
        } else {
            (WHISPER_MODEL_EN, "Downloading speech model")
        };
        download(url, &whisper_model(s), &mut |f| progress(what, f))?;
    }
    if s.hebrew() {
        // The graphics driver compiles whisper's code the first time (about a minute); do it
        // now rather than on the first thing they say.
        progress("Getting your graphics card ready (first time only, about a minute)", 1.0);
        let stt = Stt::start(s)?;
        let _ = stt.transcribe(&vec![0.0; 16000]);
    }
    if !piper_exe().is_file() {
        let zip = d.join("piper.zip");
        download(PIPER_ZIP, &zip, &mut |f| progress("Downloading offline voice", f))?;
        extract(&zip, &d, |name| name.starts_with("piper/"), false)?;
        let _ = std::fs::remove_file(&zip);
    }
    let m = voice_model(&s.voice);
    if !m.with_extension("onnx.json").is_file() {
        download(&voice_url(&s.voice, "onnx.json"), &m.with_extension("onnx.json"), &mut |_| {})?;
    }
    if !m.is_file() {
        download(&voice_url(&s.voice, "onnx"), &m, &mut |f| progress("Downloading offline voice", f))?;
    }
    progress("Voice is ready", 1.0);
    Ok(())
}

fn download(url: &str, to: &Path, progress: &mut dyn FnMut(f32)) -> Result<(), String> {
    let resp = ureq::get(url).call().map_err(|e| format!("Download failed ({url}): {e}"))?;
    let total: u64 = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let part = to.with_extension("part");
    let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut r = resp.into_body().into_reader();
    let mut buf = vec![0u8; 1 << 16];
    let mut got = 0u64;
    let mut last = Instant::now();
    loop {
        let n = r.read(&mut buf).map_err(|e| format!("Download failed: {e}"))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        if total > 0 && last.elapsed() > Duration::from_millis(150) {
            progress(got as f32 / total as f32);
            last = Instant::now();
        }
    }
    drop(f);
    if total > 0 && got != total {
        let _ = std::fs::remove_file(&part);
        return Err("Download was cut off; try again.".into());
    }
    std::fs::rename(&part, to).map_err(|e| e.to_string())
}

/// Extracts the entries `want` accepts into `to`; `flat` drops their folders.
fn extract(zip: &Path, to: &Path, want: impl Fn(&str) -> bool, flat: bool) -> Result<(), String> {
    let f = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut a = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    for i in 0..a.len() {
        let mut e = a.by_index(i).map_err(|e| e.to_string())?;
        if e.is_dir() || !want(e.name()) {
            continue;
        }
        let Some(rel) = e.enclosed_name() else { continue };
        let out = if flat { to.join(rel.file_name().unwrap()) } else { to.join(rel) };
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut o = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut e, &mut o).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ------------------------------------------------------------------ speech to text

pub struct Stt {
    child: Child,
    port: u16,
    /// Started for Hebrew + English.
    pub hebrew: bool,
}

impl Stt {
    pub fn start(s: &Settings) -> Result<Stt, String> {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| e.to_string())?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 6);
        let exe = whisper_exe(s);
        let mut cmd = Command::new(&exe);
        cmd.current_dir(exe.parent().unwrap())
            .arg("-m")
            .arg(whisper_model(s))
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "-t", &threads.to_string()])
            .args(["-l", if s.hebrew() { "auto" } else { "en" }])
            // keep the GPU's compiled code between runs, so only the very first start is slow
            .env("CUDA_CACHE_MAXSIZE", "4294967296")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let child = cmd.spawn().map_err(|e| format!("Couldn't start speech recognition: {e}"))?;
        let mut stt = Stt { child, port, hebrew: s.hebrew() };
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(60) {
            if !matches!(stt.child.try_wait(), Ok(None)) {
                return Err("Speech recognition stopped while starting.".into());
            }
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Ok(stt);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = stt.child.kill();
        Err("Speech recognition took too long to start.".into())
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// 16 kHz mono samples to text ("" if nothing was said).
    pub fn transcribe(&self, samples: &[f32]) -> Result<String, String> {
        let wav = wav_bytes(samples, 16000);
        let boundary = "----companionrs7d3f";
        let mut body = vec![];
        let field = |b: &mut Vec<u8>, name: &str, val: &str| {
            b.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n").as_bytes());
        };
        field(&mut body, "response_format", "json");
        field(&mut body, "temperature", "0.0");
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(&wav);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut resp = ureq::post(&format!("http://127.0.0.1:{}/inference", self.port))
            .config()
            .timeout_global(Some(Duration::from_secs(180)))
            .build()
            .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
            .send(&body[..])
            .map_err(|e| format!("Speech recognition failed: {e}"))?;
        let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(clean_transcript(v["text"].as_str().unwrap_or("")))
    }
}

impl Drop for Stt {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Drops whisper's non-speech markers ("[BLANK_AUDIO]", "(music)") and its silence guesses.
fn clean_transcript(t: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    let mut star = false;
    for c in t.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            '*' => star = !star,
            _ if depth == 0 && !star => out.push(c),
            _ => {}
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let l = out.to_lowercase();
    let junk = [
        "you", "you.", "thank you.", "thanks for watching!", "thank you for watching.", "bye.", ".",
        "תודה.", "תודה רבה.", "תודה רבה!", "תודה שצפיתם.", "תודה שצפיתם!", "כתוביות", "...",
    ];
    if junk.contains(&l.as_str()) { String::new() } else { out }
}

pub fn wav_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    let data_len = (samples.len() * 2) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    b
}

/// Reads a 16-bit PCM WAV: (mono samples, sample rate).
pub fn read_wav(bytes: &[u8]) -> Option<(Vec<f32>, u32)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return None;
    }
    let mut i = 12;
    let (mut rate, mut ch) = (22050u32, 1usize);
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        let body = &bytes[i + 8..(i + 8 + len).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            ch = u16::from_le_bytes([body[2], body[3]]) as usize;
            rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
        } else if id == b"data" {
            let ch = ch.max(1);
            let s: Vec<f32> = body
                .chunks_exact(2 * ch)
                .map(|f| i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0)
                .collect();
            return Some((s, rate));
        }
        i += 8 + len + (len & 1);
    }
    None
}

// ------------------------------------------------------------------ microphone

pub struct Rec {
    /// Set to stop now (and keep what was said).
    pub stop: Arc<AtomicBool>,
    /// Set to stop and throw it away.
    pub cancel: Arc<AtomicBool>,
    /// Current loudness 0..1 as f32 bits, for the level ring.
    pub level: Arc<AtomicU32>,
}

impl Rec {
    pub fn new() -> Rec {
        Rec { stop: Arc::new(AtomicBool::new(false)), cancel: Arc::new(AtomicBool::new(false)), level: Arc::new(AtomicU32::new(0)) }
    }
}

/// Records from the default microphone until `stop`, `cancel`, or `silence_secs` of quiet after
/// speech. Returns 16 kHz mono (empty if cancelled or nothing was said).
pub fn record(rec: &Rec, silence_secs: f32) -> Result<Vec<f32>, String> {
    let host = cpal::default_host();
    let dev = host.default_input_device().ok_or("No microphone found.")?;
    let cfg = dev.default_input_config().map_err(|e| format!("Microphone: {e}"))?;
    let rate = cfg.sample_rate().0 as f64;
    let chans = cfg.channels() as usize;
    let buf: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let err_cb = |e| eprintln!("mic: {e}");
    let stream_cfg: cpal::StreamConfig = cfg.clone().into();
    let b = buf.clone();
    let mono = move |data: &[f32]| {
        let mut g = b.lock().unwrap();
        for f in data.chunks(chans) {
            g.push(f.iter().sum::<f32>() / chans as f32);
        }
    };
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(&stream_cfg, move |d: &[f32], _| mono(d), err_cb, None),
        cpal::SampleFormat::I16 => {
            dev.build_input_stream(&stream_cfg, move |d: &[i16], _| mono(&d.iter().map(|s| *s as f32 / 32768.0).collect::<Vec<_>>()), err_cb, None)
        }
        cpal::SampleFormat::U16 => dev.build_input_stream(
            &stream_cfg,
            move |d: &[u16], _| mono(&d.iter().map(|s| (*s as f32 - 32768.0) / 32768.0).collect::<Vec<_>>()),
            err_cb,
            None,
        ),
        f => return Err(format!("Microphone format {f:?} isn't supported.")),
    }
    .map_err(|e| format!("Couldn't open the microphone: {e}"))?;
    stream.play().map_err(|e| format!("Couldn't start the microphone: {e}"))?;

    let t0 = Instant::now();
    let frame = (rate * 0.03) as usize; // 30 ms
    let mut pos = 0usize;
    let mut floor = 0.004f32;
    let mut speech_ms = 0u32;
    let mut started = false;
    let mut quiet_ms = 0u32;
    loop {
        std::thread::sleep(Duration::from_millis(30));
        if rec.cancel.load(Ordering::Relaxed) {
            return Ok(vec![]);
        }
        let g = buf.lock().unwrap();
        while pos + frame <= g.len() {
            let rms = (g[pos..pos + frame].iter().map(|s| s * s).sum::<f32>() / frame as f32).sqrt();
            pos += frame;
            store_level(&rec.level, rms);
            if t0.elapsed() < Duration::from_millis(250) {
                floor = floor.max(rms * 0.9).min(0.05);
                continue;
            }
            let thresh = (floor * 3.0).max(0.012);
            if rms > thresh {
                speech_ms += 30;
                quiet_ms = 0;
                if speech_ms >= 150 {
                    started = true;
                }
            } else {
                speech_ms = speech_ms.saturating_sub(30);
                quiet_ms += 30;
                if !started {
                    floor = floor * 0.98 + rms * 0.02;
                }
            }
        }
        drop(g);
        let done = rec.stop.load(Ordering::Relaxed)
            || (started && quiet_ms as f32 >= silence_secs * 1000.0)
            || (!started && t0.elapsed() > Duration::from_secs(12))
            || t0.elapsed() > Duration::from_secs(120);
        if done {
            break;
        }
    }
    drop(stream);
    rec.level.store(0, Ordering::Relaxed);
    if !started && !rec.stop.load(Ordering::Relaxed) {
        return Ok(vec![]);
    }
    let raw = std::mem::take(&mut *buf.lock().unwrap());
    Ok(resample(&raw, rate, 16000.0))
}

/// Mic loudness for the UI, 0..1. On a decibel scale, so normal speech fills most of the range
/// (a linear scale left it at a few percent unless you shouted). It rises fast and falls a
/// little slower, so it follows syllables without flickering.
pub fn mic_loudness(rms: f32, old: f32) -> f32 {
    let db = 20.0 * rms.max(1e-6).log10();
    // about -52 dB is room noise, -20 dB is talking up close
    let new = ((db + 52.0) / 32.0).clamp(0.0, 1.0);
    if new > old { old + (new - old) * 0.7 } else { old * 0.75 + new * 0.25 }
}

fn store_level(level: &AtomicU32, rms: f32) {
    let old = f32::from_bits(level.load(Ordering::Relaxed));
    level.store(mic_loudness(rms, old).to_bits(), Ordering::Relaxed);
}

#[cfg(test)]
#[test]
fn loudness_scale() {
    let settle = |rms: f32| (0..20).fold(0.0, |l, _| mic_loudness(rms, l));
    assert!(settle(0.002) < 0.15, "room noise stays dark");
    assert!(settle(0.03) > TALKING, "normal speech shows as talking");
    assert!(settle(0.1) > 0.9, "loud speech fills it");
}

/// Above this the UI shows that they're talking.
pub const TALKING: f32 = 0.35;

/// Streams the default microphone as 16 kHz mono chunks (about every 60 ms) until `stop`.
/// `level` gets the loudness for the UI. If the mic is unplugged, stops sending, or Windows
/// switches to another default mic (headset plugged in), it reopens the current default.
pub fn mic_stream(stop: &AtomicBool, level: &AtomicU32, on_chunk: &mut dyn FnMut(&[f32])) -> Result<(), String> {
    let mut first = true;
    while !stop.load(Ordering::Relaxed) {
        match mic_stream_once(stop, level, on_chunk) {
            Ok(()) => {}
            // no mic right now: say so once, then keep looking for one
            Err(e) if first => {
                eprintln!("mic: {e}");
            }
            Err(_) => {}
        }
        first = false;
        level.store(0, Ordering::Relaxed);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(1) && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}

/// One run of `mic_stream` on one device; returns when it should be reopened.
fn mic_stream_once(stop: &AtomicBool, level: &AtomicU32, on_chunk: &mut dyn FnMut(&[f32])) -> Result<(), String> {
    let host = cpal::default_host();
    let dev = host.default_input_device().ok_or("No microphone found.")?;
    let dev_name = dev.name().unwrap_or_default();
    let cfg = dev.default_input_config().map_err(|e| format!("Microphone: {e}"))?;
    let rate = cfg.sample_rate().0 as f64;
    let chans = cfg.channels() as usize;
    let buf: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let broken = Arc::new(AtomicBool::new(false));
    let br = broken.clone();
    let err_cb = move |e| {
        eprintln!("mic: {e}");
        br.store(true, Ordering::Relaxed);
    };
    let stream_cfg: cpal::StreamConfig = cfg.clone().into();
    let b = buf.clone();
    let mono = move |data: &[f32]| {
        let mut g = b.lock().unwrap();
        for f in data.chunks(chans) {
            g.push(f.iter().sum::<f32>() / chans as f32);
        }
    };
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(&stream_cfg, move |d: &[f32], _| mono(d), err_cb, None),
        cpal::SampleFormat::I16 => {
            dev.build_input_stream(&stream_cfg, move |d: &[i16], _| mono(&d.iter().map(|s| *s as f32 / 32768.0).collect::<Vec<_>>()), err_cb, None)
        }
        cpal::SampleFormat::U16 => dev.build_input_stream(
            &stream_cfg,
            move |d: &[u16], _| mono(&d.iter().map(|s| (*s as f32 - 32768.0) / 32768.0).collect::<Vec<_>>()),
            err_cb,
            None,
        ),
        f => return Err(format!("Microphone format {f:?} isn't supported.")),
    }
    .map_err(|e| format!("Couldn't open the microphone: {e}"))?;
    stream.play().map_err(|e| format!("Couldn't start the microphone: {e}"))?;
    // carry the fractional resampling position across chunks so there are no clicks
    let step = rate / 16000.0;
    let mut pos = 0.0f64;
    let mut tail: Vec<f32> = vec![];
    let mut last_data = Instant::now();
    let mut last_check = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(60));
        if broken.load(Ordering::Relaxed) || last_data.elapsed() > Duration::from_secs(3) {
            return Ok(()); // unplugged or stuck: reopen
        }
        if last_check.elapsed() > Duration::from_secs(3) {
            last_check = Instant::now();
            let now = cpal::default_host().default_input_device().and_then(|d| d.name().ok()).unwrap_or_default();
            if now != dev_name {
                return Ok(()); // another mic became the default
            }
        }
        let fresh = std::mem::take(&mut *buf.lock().unwrap());
        if fresh.is_empty() {
            continue;
        }
        last_data = Instant::now();
        let mut data = std::mem::take(&mut tail);
        data.extend(fresh);
        let mut out = Vec::with_capacity((data.len() as f64 / step) as usize + 1);
        while pos + step < data.len() as f64 {
            let j = pos as usize;
            let end = ((pos + step) as usize).min(data.len()).max(j + 1);
            out.push(data[j..end].iter().sum::<f32>() / (end - j) as f32);
            pos += step;
        }
        let used = pos as usize;
        tail = data[used..].to_vec();
        pos -= used as f64;
        if !out.is_empty() {
            let rms = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
            store_level(level, rms);
            on_chunk(&out);
        }
    }
    drop(stream);
    level.store(0, Ordering::Relaxed);
    Ok(())
}

fn resample(s: &[f32], from: f64, to: f64) -> Vec<f32> {
    if s.is_empty() || (from - to).abs() < 1.0 {
        return s.to_vec();
    }
    let step = from / to;
    let n = (s.len() as f64 / step) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let x = i as f64 * step;
        let j = x as usize;
        let t = (x - j as f64) as f32;
        let a = s[j];
        let b = *s.get(j + 1).unwrap_or(&a);
        if step > 1.5 {
            // downsampling a lot: average the window to avoid harsh aliasing
            let end = ((x + step) as usize).min(s.len());
            let w = &s[j..end.max(j + 1)];
            out.push(w.iter().sum::<f32>() / w.len() as f32);
        } else {
            out.push(a + (b - a) * t);
        }
    }
    out
}

// ------------------------------------------------------------------ speaking

enum SpeakCmd {
    Say(u64, String),
    Restart,
}

/// Speaks sentences one after another (Azure's natural voices, or Piper offline) without
/// blocking the caller.
pub struct Speaker {
    tx: Sender<SpeakCmd>,
    epoch: Arc<AtomicU64>,
    /// Sentences waiting or being synthesized.
    pending: Arc<AtomicU32>,
    player: Player,
    settings: Arc<Mutex<(Settings, Option<String>)>>,
}

pub type Hint = Box<dyn Fn(String) + Send>;

impl Speaker {
    /// `hint` shows a short message to the user (e.g. "Azure didn't accept the key").
    pub fn new(settings: Settings, hint: Hint) -> Speaker {
        let (tx, rx) = channel();
        let epoch = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(AtomicU32::new(0));
        let player = Player::new();
        let settings = Arc::new(Mutex::new((settings, crate::azure::load_key())));
        let (e, p, pl, s) = (epoch.clone(), pending.clone(), player.clone(), settings.clone());
        std::thread::spawn(move || speak_thread(rx, e, p, pl, s, hint));
        Speaker { tx, epoch, pending, player, settings }
    }

    pub fn say(&self, text: &str) {
        let t = speakable(text);
        if t.trim().is_empty() {
            return;
        }
        self.pending.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(SpeakCmd::Say(self.epoch.load(Ordering::SeqCst), t));
    }

    /// Stops talking right away and drops everything queued.
    pub fn stop(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.player.clear();
    }

    pub fn speaking(&self) -> bool {
        self.pending.load(Ordering::SeqCst) > 0 || self.player.busy()
    }

    /// New settings (and the Azure key, which may have changed too).
    pub fn update(&self, s: &Settings) {
        let mut g = self.settings.lock().unwrap();
        let restart = g.0.voice != s.voice || g.0.speech_speed != s.speech_speed;
        *g = (s.clone(), crate::azure::load_key());
        drop(g);
        self.player.set_volume(s.volume);
        self.player.set_pitch(s.voice_pitch);
        if restart {
            let _ = self.tx.send(SpeakCmd::Restart);
        }
    }
}

struct Piper {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<String>,
}

impl Piper {
    fn start(s: &Settings) -> Result<Piper, String> {
        let mut child = Command::new(piper_exe())
            .current_dir(piper_exe().parent().unwrap())
            .arg("-m")
            .arg(voice_model(&s.voice))
            .args(["--json-input", "-q", "--sentence_silence", "0.1", "--length_scale"])
            .arg(format!("{:.2}", s.speech_speed.clamp(0.6, 1.6)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Couldn't start the voice: {e}"))?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, out) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Ok(Piper { child, stdin, out })
    }

    fn synth(&mut self, text: &str, n: u64) -> Result<Vec<f32>, String> {
        let file = std::env::temp_dir().join(format!("companion-rs-{}-{n}.wav", std::process::id()));
        let line = serde_json::json!({"text": text, "output_file": file.to_string_lossy()});
        writeln!(self.stdin, "{line}").and_then(|_| self.stdin.flush()).map_err(|e| e.to_string())?;
        self.out.recv_timeout(Duration::from_secs(30)).map_err(|_| "The voice stopped responding.".to_string())?;
        let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&file);
        let (s, rate) = read_wav(&bytes).ok_or("Bad audio from the voice.")?;
        Ok(resample(&s, rate as f64, PLAY_RATE as f64))
    }
}

impl Drop for Piper {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn speak_thread(
    rx: Receiver<SpeakCmd>,
    epoch: Arc<AtomicU64>,
    pending: Arc<AtomicU32>,
    player: Player,
    settings: Arc<Mutex<(Settings, Option<String>)>>,
    hint: Hint,
) {
    let mut piper: Option<Piper> = None;
    let mut n = 0u64;
    // after an Azure error, use the offline voice for a minute instead of failing every sentence
    let mut azure_paused_until: Option<Instant> = None;
    let mut told_hebrew = false;
    while let Ok(cmd) = rx.recv() {
        let (e, text) = match cmd {
            SpeakCmd::Restart => {
                piper = None;
                continue;
            }
            SpeakCmd::Say(e, text) => (e, text),
        };
        let current = || e == epoch.load(Ordering::SeqCst);
        if current() {
            let (s, key) = settings.lock().unwrap().clone();
            let hebrew = crate::azure::has_hebrew(&text);
            let azure_ok = azure_paused_until.is_none_or(|t| Instant::now() > t);
            let mut done = false;
            if let (true, true, Some(key)) = (s.natural_voice && azure_ok, !s.azure_region.trim().is_empty(), key.as_deref()) {
                let req = crate::azure::Request {
                    key,
                    region: &s.azure_region,
                    voice_en: &s.azure_voice_en,
                    voice_he: &s.azure_voice_he,
                    length_scale: s.speech_speed,
                };
                let mut prev = 0.0f32;
                let r = crate::azure::synth(&req, &text, &mut |chunk| {
                    if !current() {
                        return false;
                    }
                    // 24 kHz -> 48 kHz
                    let mut out = Vec::with_capacity(chunk.len() * 2);
                    for x in chunk {
                        out.push((prev + x) * 0.5);
                        out.push(x);
                        prev = x;
                    }
                    player.push(out);
                    true
                });
                match r {
                    Ok(()) => done = true,
                    Err(err) => {
                        azure_paused_until = Some(Instant::now() + Duration::from_secs(60));
                        hint(format!("{err} Using the offline voice for now."));
                    }
                }
            }
            if !done && hebrew {
                // the offline voice can't speak Hebrew
                if !told_hebrew {
                    told_hebrew = true;
                    hint("Hebrew replies need the natural voice (Azure). Set it up in Settings.".into());
                }
                done = true;
            }
            if !done && piper_ready(&s) {
                if piper.as_mut().is_none_or(|p| !matches!(p.child.try_wait(), Ok(None))) {
                    piper = Piper::start(&s).ok();
                }
                if let Some(p) = piper.as_mut() {
                    n += 1;
                    match p.synth(&text, n) {
                        Ok(samples) => {
                            if current() {
                                player.push(samples);
                            }
                        }
                        Err(_) => piper = None,
                    }
                }
            }
        }
        pending.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Turns a reply into something nice to hear: no code, markdown or links.
pub fn speakable(text: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if !in_code {
                out.push_str(" (I put some code in the chat.) ");
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        out.push_str(line);
        out.push(' ');
    }
    let mut s: String = out.chars().filter(|c| !matches!(c, '*' | '#' | '`' | '_' | '>' | '~')).collect();
    while let Some(a) = s.find("http") {
        let end = s[a..].find(char::is_whitespace).map_or(s.len(), |e| a + e);
        s.replace_range(a..end, "the link");
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Splits off complete sentences from a growing reply, so speaking can start early.
pub fn take_sentences(buf: &mut String, flush: bool) -> Vec<String> {
    let mut out = vec![];
    loop {
        let idx = buf.char_indices().find_map(|(i, c)| {
            let next = buf[i + c.len_utf8()..].chars().next();
            let end = matches!(c, '.' | '!' | '?' | '\n') && next.is_some_and(char::is_whitespace);
            // don't speak half a code block
            (end && buf[..i].matches("```").count() % 2 == 0).then_some(i + c.len_utf8())
        });
        match idx {
            Some(i) if i >= 12 || buf[..i].trim().len() > 1 => {
                let s: String = buf.drain(..i).collect();
                if !s.trim().is_empty() {
                    out.push(s.trim().to_string());
                }
            }
            _ => break,
        }
    }
    if flush && !buf.trim().is_empty() {
        out.push(std::mem::take(buf).trim().to_string());
    }
    out
}

// ------------------------------------------------------------------ playback

const PLAY_RATE: u32 = 48000;

/// Default output and input device names (for diagnostics).
pub fn device_names() -> String {
    let h = cpal::default_host();
    let name = |d: Option<cpal::Device>| d.and_then(|d| d.name().ok()).unwrap_or_else(|| "(none)".into());
    format!("output: {}\ninput: {}", name(h.default_output_device()), name(h.default_input_device()))
}

#[derive(Clone)]
pub struct Player {
    q: Arc<Mutex<VecDeque<f32>>>,
    vol: Arc<AtomicU32>,
    /// moves the voice's pitch (keeps its speed); also holds back ~70 ms while active
    shift: Arc<Mutex<crate::pitch::Shifter>>,
    wake: Sender<()>,
}

impl Player {
    pub fn new() -> Player {
        let q = Arc::new(Mutex::new(VecDeque::new()));
        let vol = Arc::new(AtomicU32::new(0.8f32.to_bits()));
        let shift = Arc::new(Mutex::new(crate::pitch::Shifter::new()));
        let (wake, rx) = channel();
        let (q2, v2, sh2) = (q.clone(), vol.clone(), shift.clone());
        std::thread::spawn(move || play_thread(rx, q2, v2, sh2));
        Player { q, vol, shift, wake }
    }
    pub fn push(&self, s: Vec<f32>) {
        let mut sh = self.shift.lock().unwrap();
        let s = if sh.active() || sh.holding() { sh.process(&s) } else { s };
        drop(sh);
        self.q.lock().unwrap().extend(s);
        let _ = self.wake.send(());
    }
    pub fn clear(&self) {
        self.shift.lock().unwrap().reset();
        self.q.lock().unwrap().clear();
    }
    pub fn busy(&self) -> bool {
        !self.q.lock().unwrap().is_empty() || self.shift.lock().unwrap().holding()
    }
    pub fn set_volume(&self, v: f32) {
        self.vol.store(v.to_bits(), Ordering::Relaxed);
    }
    /// Semitones up or down; 0 leaves the voice as it is.
    pub fn set_pitch(&self, semitones: f32) {
        self.shift.lock().unwrap().set_semitones(semitones);
    }
    /// Speaking speed (1 = as it comes in), for voices without a speed setting of their own.
    pub fn set_tempo(&self, t: f32) {
        self.shift.lock().unwrap().set_tempo(t);
    }
}

/// How loud the voice coming out of the speakers is right now, 0..1 (f32 bits).
pub static OUT_LEVEL: AtomicU32 = AtomicU32::new(0);

pub fn out_level() -> f32 {
    f32::from_bits(OUT_LEVEL.load(Ordering::Relaxed))
}

/// Opens the speakers only while there's something to say (so the audio device can sleep).
fn play_thread(rx: Receiver<()>, q: Arc<Mutex<VecDeque<f32>>>, vol: Arc<AtomicU32>, shift: Arc<Mutex<crate::pitch::Shifter>>) {
    while rx.recv().is_ok() {
        let Some(dev) = cpal::default_host().default_output_device() else {
            q.lock().unwrap().clear();
            shift.lock().unwrap().reset();
            continue;
        };
        let Ok(cfg) = dev.default_output_config() else { continue };
        let rate = cfg.sample_rate().0;
        let chans = cfg.channels() as usize;
        // resample from PLAY_RATE to the device rate on the fly
        let step = PLAY_RATE as f64 / rate as f64;
        let (q2, v2) = (q.clone(), vol.clone());
        let mut phase = 0.0f64;
        let mut cur = 0.0f32;
        let mut next = 0.0f32;
        let mut fill = move |out: &mut dyn FnMut(usize, f32), frames: usize| {
            let mut g = q2.lock().unwrap();
            let v = f32::from_bits(v2.load(Ordering::Relaxed));
            let mut peak = 0.0f32;
            for i in 0..frames {
                phase += step;
                while phase >= 1.0 {
                    phase -= 1.0;
                    cur = next;
                    next = g.pop_front().unwrap_or(0.0);
                }
                let raw = cur + (next - cur) * phase as f32;
                peak = peak.max(raw.abs());
                out(i, (raw * v).clamp(-1.0, 1.0));
            }
            // smoothed, so the glow breathes with the voice instead of flickering
            let old = out_level();
            let new = (peak * 2.5).min(1.0);
            let lvl = if new > old { old + (new - old) * 0.6 } else { old * 0.85 + new * 0.15 };
            OUT_LEVEL.store(lvl.to_bits(), Ordering::Relaxed);
        };
        let scfg: cpal::StreamConfig = cfg.clone().into();
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => dev.build_output_stream(
                &scfg,
                move |d: &mut [f32], _| {
                    let frames = d.len() / chans;
                    fill(&mut |i, s| d[i * chans..(i + 1) * chans].fill(s), frames)
                },
                |e| eprintln!("speaker: {e}"),
                None,
            ),
            cpal::SampleFormat::I16 => dev.build_output_stream(
                &scfg,
                move |d: &mut [i16], _| {
                    let frames = d.len() / chans;
                    fill(&mut |i, s| d[i * chans..(i + 1) * chans].fill((s * 32767.0) as i16), frames)
                },
                |e| eprintln!("speaker: {e}"),
                None,
            ),
            _ => continue,
        };
        let Ok(stream) = stream else { continue };
        if stream.play().is_err() {
            continue;
        }
        // keep the stream open until it has been quiet for a moment
        let mut idle = 0;
        while idle < 15 {
            std::thread::sleep(Duration::from_millis(100));
            while rx.try_recv().is_ok() {}
            if q.lock().unwrap().is_empty() {
                // nothing new came in: play the end the pitch shifter was still holding back
                let rest = shift.lock().unwrap().flush();
                if rest.is_empty() {
                    idle += 1;
                } else {
                    q.lock().unwrap().extend(rest);
                    idle = 0;
                }
            } else {
                idle = 0
            }
        }
        drop(stream);
        OUT_LEVEL.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sentences() {
        let mut b = "Hey there! How's it going? I was".to_string();
        assert_eq!(take_sentences(&mut b, false), vec!["Hey there!", "How's it going?"]);
        assert_eq!(b, " I was");
        assert_eq!(take_sentences(&mut b, true), vec!["I was"]);
    }
    #[test]
    fn transcript() {
        assert_eq!(clean_transcript(" [BLANK_AUDIO]"), "");
        assert_eq!(clean_transcript(" Hello (laughs) there"), "Hello there");
    }
    #[test]
    fn urls() {
        assert_eq!(voice_url("en_US-lessac-medium", "onnx"), "https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx");
        assert_eq!(speakable("**Hi** see https://x.y now"), "Hi see the link now");
    }
}
