//! The memory keeper: after a conversation goes quiet, it reads what was said since last time
//! and updates the memory list (memory.txt), the way a friend remembers what you told them.
//!
//! The live voice model can save facts itself (the remember tool), but in the middle of a call
//! it hardly ever does. So this asks Gemini's ordinary text model (same API key) to merge the
//! new conversation into the list: add what's new, update what changed, fold duplicates.
//! Without a Gemini key it asks Claude instead, through Claude Code (a small, quick model).

use crate::config::{self, Msg, Role, Settings};
use serde_json::{Value, json};
use std::sync::OnceLock;

const API: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Requests give up after 90 s, so a stuck one doesn't block the next try.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(90))).build().into()
}

/// Most lines the memory keeps; older trivia gets folded or dropped past this.
const MAX_FACTS: usize = 80;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct State {
    /// Timestamp of the last message already read into memory.
    last_ts: i64,
}

fn state_path() -> std::path::PathBuf {
    config::data_dir().join("memory-state.json")
}

fn load_state() -> State {
    std::fs::read_to_string(state_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_state(st: &State) {
    if let Ok(s) = serde_json::to_string(st) {
        let _ = config::write_atomic(&state_path(), s.as_bytes());
    }
}

/// Messages not read into memory yet (only real conversation: no notes or check-ins).
pub fn unread(msgs: &[Msg]) -> Vec<&Msg> {
    let since = load_state().last_ts;
    msgs.iter().filter(|m| m.ts > since && m.role != Role::Note && !m.checkin).collect()
}

/// Worth an update: they said at least a few things since last time.
pub fn due(msgs: &[Msg]) -> bool {
    unread(msgs).iter().filter(|m| m.role == Role::User).count() >= 4
}

/// Gemini's text models for this: the Flash models the key can use, best first (listed once).
fn models(key: &str) -> Result<Vec<String>, String> {
    static PICKED: OnceLock<Vec<String>> = OnceLock::new();
    if let Some(m) = PICKED.get() {
        return Ok(m.clone());
    }
    let text = agent().get(&format!("{API}/models?pageSize=200&key={key}"))
        .call()
        .map_err(|e| format!("couldn't list Gemini models: {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = v["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["supportedGenerationMethods"].as_array().is_some_and(|a| a.iter().any(|x| x == "generateContent")))
        .filter_map(|m| m["name"].as_str().map(|n| n.trim_start_matches("models/").to_string()))
        .filter(|n| n.contains("flash") && !["image", "tts", "live", "audio", "embed", "8b", "omni", "transcribe"].iter().any(|x| n.contains(x)))
        .collect();
    // the "latest" alias, then newest numbered version first, stable before preview; the
    // lighter "lite" models last, as a fallback when the others are busy
    names.sort_by(|a, b| sort_key(a).partial_cmp(&sort_key(b)).unwrap_or(std::cmp::Ordering::Equal));
    // the four best, plus two lite ones to fall back on
    let (lite, full): (Vec<String>, Vec<String>) = names.into_iter().partition(|n| n.contains("lite"));
    let names: Vec<String> = full.into_iter().take(4).chain(lite.into_iter().take(2)).collect();
    if names.is_empty() {
        return Err("no Gemini Flash model available for this key".into());
    }
    Ok(PICKED.get_or_init(|| names).clone())
}

/// Smaller sorts first: (lite, not the latest alias, minus the version, preview).
fn sort_key(n: &str) -> (bool, bool, f32, bool) {
    let version = n
        .split('-')
        .find_map(|p| p.parse::<f32>().ok())
        .unwrap_or(0.0);
    (n.contains("lite"), !n.contains("latest"), -version, n.contains("preview") || n.contains("exp"))
}

fn prompt(s: &Settings, memory: &str, convo: &[&Msg]) -> String {
    let user = s.user();
    let mut p = format!(
        "You keep the memory of {name}, an AI friend who talks with {user} (by voice, often in Hebrew mixed with English) \
while they play games, study, code or just hang out. The memory is a list of facts {name} reads before every \
conversation, so it can know {user} better over time, like a real friend would.

Read the new conversation below and return the UPDATED memory list:
- Add what's worth remembering about {user}: games they play and how they feel about them, what they study or work \
on, projects, people and pets in their life, routines, plans and goals, likes and dislikes, what they find hard or \
easy, what helps them, running jokes, how they like to be talked to, and things they said they'd do (with the date, \
so {name} can ask about it later).
- Write each fact as one short line in English starting with \"- \". Put a month and year on things that change \
(\"Dec 2026: studying for an RSA identity governance course\").
- Merge duplicates, update facts that changed, and keep every old fact that is still true. Drop things that are \
only about one moment (\"asked what an error message means\") unless they show something lasting.
- Never store passwords, keys, addresses, or health details beyond what {user} clearly wants remembered.
- At most {MAX_FACTS} lines. Return only the list, nothing else. If there's nothing new, return the current list as it is.

Current memory:
{mem}

New conversation:
",
        name = if s.name.trim().is_empty() { "Buddy" } else { s.name.trim() },
        mem = if memory.trim().is_empty() { "(empty)" } else { memory.trim() },
    );
    for m in convo.iter().rev().take(200).rev() {
        let who = if m.role == Role::User { user.as_str() } else { "Friend" };
        let t = chrono::DateTime::from_timestamp(m.ts, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let text: String = m.text.chars().take(500).collect();
        p.push_str(&format!("[{t}] {who}: {text}\n"));
    }
    p
}

/// Keeps only well-formed "- fact" lines.
fn clean(reply: &str) -> String {
    let mut out = String::new();
    for l in reply.lines() {
        let l = l.trim();
        // only list items: "Here's the list:" and code fences aren't facts
        let Some(fact) = l.strip_prefix(['-', '*', '•']) else { continue };
        let fact = fact.trim();
        if fact.is_empty() {
            continue;
        }
        out.push_str("- ");
        out.push_str(fact);
        out.push('\n');
    }
    out.lines().take(MAX_FACTS).map(|l| format!("{l}\n")).collect()
}

/// Who writes the updated list.
pub enum Writer {
    Gemini(String),
    Claude(std::path::PathBuf),
}

impl Writer {
    /// Gemini if there's a key, otherwise Claude Code if it's installed.
    pub fn pick(s: &Settings) -> Option<Writer> {
        crate::gemini::load_key().map(Writer::Gemini).or_else(|| crate::brain::find_claude(s).map(Writer::Claude))
    }
}

/// Reads the unread conversation into memory. Returns the new memory text, or None if there
/// was nothing to do. `dry_run` prints instead of saving.
pub fn update(s: &Settings, writer: &Writer, msgs: &[Msg], dry_run: bool) -> Result<Option<String>, String> {
    let convo = unread(msgs);
    if convo.is_empty() {
        return Ok(None);
    }
    let last_ts = convo.iter().map(|m| m.ts).max().unwrap_or(0);
    let old = config::load_memory();
    let text = prompt(s, &old, &convo);
    let (m, reply) = match writer {
        Writer::Gemini(key) => ask_gemini(key, &text)?,
        Writer::Claude(exe) => ("claude haiku".to_string(), ask_claude(exe, &text)?),
    };
    let new = clean(&reply);
    // a safety net against a bad answer wiping the memory
    let (old_n, new_n) = (old.lines().filter(|l| !l.trim().is_empty()).count(), new.lines().count());
    if new_n == 0 || (old_n >= 6 && new_n * 2 < old_n) {
        return Err(format!("the memory update looked wrong ({old_n} facts became {new_n}), so it was skipped"));
    }
    if dry_run {
        println!("model: {m}\n--- memory now ---\n{old}\n--- would become ---\n{new}");
        return Ok(Some(new));
    }
    if !old.trim().is_empty() {
        let _ = std::fs::write(config::data_dir().join("memory.bak.txt"), &old);
    }
    config::save_memory(&new);
    save_state(&State { last_ts });
    Ok(Some(new))
}

/// One Claude Code run with no tools, settings or history: the prompt in, the text out.
fn ask_claude(exe: &std::path::Path, prompt: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    let cwd = config::data_dir().join("brain");
    let _ = std::fs::create_dir_all(&cwd);
    let mut child = std::process::Command::new(exe)
        .current_dir(&cwd)
        .args(["-p", "--output-format", "text", "--model", "haiku", "--tools", "", "--setting-sources", ""])
        .args(["--strict-mcp-config", "--disable-slash-commands", "--no-session-persistence"])
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("CLAUDECODE")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| format!("Claude Code didn't start: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(prompt.as_bytes()).map_err(|e| e.to_string())?;
    drop(stdin);
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let t = std::time::Instant::now();
    loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            let out = reader.join().unwrap_or_default();
            return if st.success() { Ok(out) } else { Err(format!("Claude Code stopped ({st})")) };
        }
        if t.elapsed() > std::time::Duration::from_secs(120) {
            let _ = child.kill();
            return Err("Claude Code took too long".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// The Gemini text models in turn until one answers: (model, reply text).
fn ask_gemini(key: &str, prompt: &str) -> Result<(String, String), String> {
    let body = json!({
        "contents": [{"role": "user", "parts": [{"text": prompt}]}],
        "generationConfig": {"temperature": 0.3},
    })
    .to_string();
    // a busy model (503) or one over its free limit (429): try the next one
    let mut last_err = String::new();
    let mut answer = None;
    for m in models(key)? {
        match agent().post(&format!("{API}/models/{m}:generateContent?key={key}"))
            .header("Content-Type", "application/json")
            .send(body.as_str())
            .and_then(|mut r| r.body_mut().read_to_string())
        {
            Ok(t) => {
                answer = Some((m, t));
                break;
            }
            Err(e) => last_err.push_str(&format!("{}Gemini ({m}): {e}", if last_err.is_empty() { "" } else { "; " })),
        }
    }
    let Some((m, text)) = answer else { return Err(last_err) };
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let reply: String = v["candidates"][0]["content"]["parts"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| p["text"].as_str()).collect())
        .unwrap_or_default();
    Ok((m, reply))
}

/// `--memorytest ping`: a tiny request to each model, to tell an outage from a bad request.
pub fn ping(key: &str) {
    if let Ok(t) = agent().get(&format!("{API}/models?pageSize=200&key={key}")).call().and_then(|mut r| r.body_mut().read_to_string()) {
        let v: Value = serde_json::from_str(&t).unwrap_or_default();
        let all: Vec<&str> = v["models"].as_array().into_iter().flatten()
            .filter(|m| m["supportedGenerationMethods"].as_array().is_some_and(|a| a.iter().any(|x| x == "generateContent")))
            .filter_map(|m| m["name"].as_str()).collect();
        println!("all: {}", all.join(", "));
    }
    match models(key) {
        Err(e) => println!("ERROR {e}"),
        Ok(ms) => {
            for m in ms {
                let body = json!({"contents": [{"role": "user", "parts": [{"text": "Say hi in one word."}]}]}).to_string();
                let t = std::time::Instant::now();
                let r = agent()
                    .post(&format!("{API}/models/{m}:generateContent?key={key}"))
                    .header("Content-Type", "application/json")
                    .send(body.as_str())
                    .and_then(|mut r| r.body_mut().read_to_string());
                match r {
                    Ok(t2) => println!("{m}: ok in {:?}: {}", t.elapsed(), t2.chars().filter(|c| !c.is_whitespace()).take(120).collect::<String>()),
                    Err(e) => println!("{m}: {e} after {:?}", t.elapsed()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cleans_lists() {
        let r = "Here you go:\n```\n- Plays chess\n* Studies Spanish\n• Has a cat\n```";
        let c = super::clean(r);
        assert!(c.contains("- Plays chess\n"));
        assert!(c.contains("- Studies Spanish\n"));
        assert!(c.contains("- Has a cat\n"));
        assert!(!c.contains("```"));
        assert!(!c.contains("Here you go"));
    }
    #[test]
    fn model_order() {
        let mut v = vec!["gemini-2.5-flash", "gemini-flash-lite-latest", "gemini-3.8-flash", "gemini-flash-latest", "gemini-3-flash-preview", "gemini-3.5-flash-lite"];
        v.sort_by(|a, b| super::sort_key(a).partial_cmp(&super::sort_key(b)).unwrap());
        assert_eq!(v, ["gemini-flash-latest", "gemini-3.8-flash", "gemini-3-flash-preview", "gemini-2.5-flash", "gemini-flash-lite-latest", "gemini-3.5-flash-lite"]);
    }
}
