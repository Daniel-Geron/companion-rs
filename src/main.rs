#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod avatar;
mod azure;
mod backend;
mod bidi;
mod brain;
mod config;
mod context;
mod core;
mod demo;
mod gemini;
mod hotkeys;
mod memory;
mod pitch;
mod icon;
mod raster;
mod secret;
mod theme;
mod voice;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let value = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let demo = flag("--demo");
    if demo && std::env::var_os("COMPANION_DATA").is_none() {
        // demo mode never touches the real chat or memory
        let d = std::env::temp_dir().join("companion-rs-demo");
        let _ = std::fs::remove_file(d.join("history.json"));
        unsafe { std::env::set_var("COMPANION_DATA", d) };
    }
    kill_children_on_exit();
    if let Some(text) = value("--selftest") {
        selftest(&text);
        return;
    }
    if let Some(text) = value("--voicetest") {
        voicetest(&text);
        return;
    }
    if let Some(path) = value("--transcribe") {
        transcribe_file(&path);
        return;
    }
    if flag("--devices") {
        println!("{}", voice::device_names());
        return;
    }
    if flag("--set-gemini-key") {
        // the key comes on stdin, so it never appears on a command line
        let mut k = String::new();
        let _ = std::io::stdin().read_line(&mut k);
        let k = k.trim();
        if k.len() < 20 || k.contains(char::is_whitespace) {
            println!("ERROR that doesn't look like an API key ({} characters)", k.len());
            return;
        }
        match gemini::save_key(k) {
            Ok(()) => println!("saved ({} characters)", k.len()),
            Err(e) => println!("ERROR {e}"),
        }
        return;
    }
    if args.iter().any(|a| a == "--memorytest") {
        // a dry run of the memory keeper on the real history: prints, saves nothing
        let key = gemini::load_key().unwrap_or_default();
        if flag("ping") {
            memory::ping(&key);
            return;
        }
        // `--memorytest claude` tries the Claude Code writer even when there's a Gemini key
        let s = config::Settings::load();
        let writer = if flag("claude") {
            brain::find_claude(&s).map(memory::Writer::Claude)
        } else {
            memory::Writer::pick(&s)
        };
        let Some(writer) = writer else {
            println!("ERROR no Gemini key and no Claude Code");
            return;
        };
        match memory::update(&s, &writer, &config::load_history(), true) {
            Ok(None) => println!("nothing new to read"),
            Ok(Some(_)) => {}
            Err(e) => println!("ERROR {e}"),
        }
        return;
    }
    if let Some(text) = value("--livetest") {
        let key = std::env::var("GEMINI_TEST_KEY").ok().or_else(gemini::load_key).unwrap_or_default();
        gemini::livetest(&config::Settings::load(), &key, &text);
        return;
    }
    if let Some(text) = value("--azuretest") {
        azuretest(&text);
        return;
    }
    if !demo && !single_instance() {
        return;
    }
    let s = config::Settings::load();
    let (rgba, width, height) = icon::rgba(64);
    let viewport = egui::ViewportBuilder::default()
        .with_title(if s.name.trim().is_empty() { "Companion".to_string() } else { s.name.trim().to_string() })
        .with_app_id("companion-rs")
        .with_inner_size([420.0, 680.0])
        .with_min_inner_size([340.0, 420.0])
        .with_icon(egui::IconData { rgba, width, height });
    if let Err(e) = backend::run(viewport, |ctx| app::App::new(ctx, demo)) {
        eprintln!("{e}");
    }
}

/// Claude Code, whisper and Piper run as child processes; a job object makes sure they end
/// when the app does, even if it crashes.
fn kill_children_on_exit() {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        AssignProcessToJobObject(job, GetCurrentProcess());
        // the handle is deliberately kept open for the life of the process
    }
}

fn single_instance() -> bool {
    let name: Vec<u16> = "Local\\companion-rs-single-instance\0".encode_utf16().collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if !h.is_null() && GetLastError() == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
            return false;
        }
    }
    true
}

/// `--selftest "hi"`: one message through Claude Code, reply printed (no window, no sound).
fn selftest(text: &str) {
    use std::sync::mpsc::channel;
    let s = config::Settings::load();
    let (tx, rx) = channel();
    let t0 = std::time::Instant::now();
    let mut b = match brain::Brain::start(&s, &config::load_history(), 1, tx) {
        Ok(b) => b,
        Err(e) => {
            println!("ERROR {e}");
            return;
        }
    };
    let look = context::wants_look(text);
    let img = if look { context::screenshot(0) } else { None };
    if let Err(e) = b.send(text, img.as_deref()) {
        println!("ERROR {e}");
        return;
    }
    let mut first = None;
    while let Ok(m) = rx.recv_timeout(std::time::Duration::from_secs(90)) {
        if let core::CoreMsg::Brain(_, ev) = m {
            match ev {
                brain::BrainEvent::Delta(_) => {
                    first.get_or_insert(t0.elapsed());
                }
                brain::BrainEvent::Done(t) => {
                    println!("first text after {:?}, done after {:?}", first.unwrap_or_default(), t0.elapsed());
                    println!("REPLY {t}");
                    return;
                }
                brain::BrainEvent::Error(e) => println!("ERROR {e}"),
                brain::BrainEvent::Stderr(e) => println!("STDERR {e}"),
                brain::BrainEvent::Usage(u, _) => println!("usage {u}"),
            }
        }
    }
    println!("ERROR timed out");
}

/// `--voicetest "text"`: Piper says it into a file, whisper writes it back (nothing is played).
fn voicetest(text: &str) {
    let s = config::Settings::load();
    if !voice::ready(&s) {
        println!("setting up voice...");
        if let Err(e) = voice::setup(&s, &mut |w, f| println!("{w} {:.0}%", f * 100.0)) {
            println!("ERROR {e}");
            return;
        }
    }
    let t0 = std::time::Instant::now();
    let stt = match voice::Stt::start(&s) {
        Ok(s) => s,
        Err(e) => {
            println!("ERROR {e}");
            return;
        }
    };
    println!("whisper started in {:?}", t0.elapsed());
    let wav = std::env::temp_dir().join("companion-voicetest.wav");
    let ok = std::process::Command::new(voice::dir().join("piper").join("piper.exe"))
        .arg("-m")
        .arg(voice::dir().join("voices").join(format!("{}.onnx", s.voice)))
        .arg("-f")
        .arg(&wav)
        .arg("-q")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(text.as_bytes())?;
            c.wait()
        })
        .is_ok();
    let Some((samples, rate)) = ok.then(|| std::fs::read(&wav).ok()).flatten().and_then(|b| voice::read_wav(&b)) else {
        println!("ERROR piper failed");
        return;
    };
    let mono16: Vec<f32> = (0..(samples.len() as u64 * 16000 / rate as u64) as usize)
        .map(|i| samples[(i as u64 * rate as u64 / 16000) as usize])
        .collect();
    let t1 = std::time::Instant::now();
    match stt.transcribe(&mono16) {
        Ok(t) => println!("HEARD {t} (in {:?})", t1.elapsed()),
        Err(e) => println!("ERROR {e}"),
    }
}

/// `--transcribe file.wav`: runs speech recognition on a 16-bit WAV and prints the text.
fn transcribe_file(path: &str) {
    let s = config::Settings::load();
    let Some((samples, rate)) = std::fs::read(path).ok().and_then(|b| voice::read_wav(&b)) else {
        println!("ERROR can't read {path}");
        return;
    };
    let mono16: Vec<f32> = (0..(samples.len() as u64 * 16000 / rate as u64) as usize)
        .map(|i| samples[(i as u64 * rate as u64 / 16000) as usize])
        .collect();
    let t0 = std::time::Instant::now();
    let stt = match voice::Stt::start(&s) {
        Ok(s) => s,
        Err(e) => {
            println!("ERROR {e}");
            return;
        }
    };
    println!("recognizer started in {:?}", t0.elapsed());
    for _ in 0..2 {
        let t1 = std::time::Instant::now();
        match stt.transcribe(&mono16) {
            Ok(t) => println!("HEARD {t} (in {:?})", t1.elapsed()),
            Err(e) => println!("ERROR {e}"),
        }
    }
}

/// `--azuretest "text"`: speaks it with Azure into %TEMP%\companion-azuretest.wav (nothing plays).
fn azuretest(text: &str) {
    let s = config::Settings::load();
    let Some(key) = azure::load_key() else {
        println!("ERROR no Azure key saved");
        return;
    };
    let req = azure::Request { key: &key, region: &s.azure_region, voice_en: &s.azure_voice_en, voice_he: &s.azure_voice_he, length_scale: s.speech_speed };
    let mut all = vec![];
    let t0 = std::time::Instant::now();
    let mut first = None;
    let r = azure::synth(&req, text, &mut |c| {
        first.get_or_insert(t0.elapsed());
        all.extend(c);
        true
    });
    println!("first audio after {:?}, all after {:?}: {:?}", first.unwrap_or_default(), t0.elapsed(), r);
    let out = std::env::temp_dir().join("companion-azuretest.wav");
    let _ = std::fs::write(&out, voice::wav_bytes(&all, 24000));
    println!("WROTE {}", out.display());
}
