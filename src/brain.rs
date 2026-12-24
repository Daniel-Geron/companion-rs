//! The companion's brain: a Claude Code process running in the background on the user's own
//! subscription (`claude -p` with stream-json in and out). One process stays alive for the
//! whole conversation, so replies start in about a second.

use crate::config::{self, Msg, Role, Settings};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub enum BrainEvent {
    /// More reply text.
    Delta(String),
    /// The turn finished; full reply text.
    Done(String),
    Error(String),
    /// What Claude Code printed to stderr (shown only if it stops).
    Stderr(String),
    /// Share of the 5-hour subscription limit used (0..1) and when it resets (unix secs).
    Usage(f32, i64),
}

pub struct Brain {
    child: Child,
    stdin: ChildStdin,
    pub turns: usize,
}

/// Finds Claude Code: the user's override, the native installer, the npm package, then PATH.
pub fn find_claude(s: &Settings) -> Option<PathBuf> {
    if !s.claude_path.trim().is_empty() {
        return Some(PathBuf::from(s.claude_path.trim()));
    }
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let mut cands = vec![];
    if let Some(h) = &home {
        cands.push(h.join(".local\\bin\\claude.exe"));
    }
    if let Some(a) = &appdata {
        cands.push(a.join("npm\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            cands.push(d.join("claude.exe"));
        }
    }
    cands.into_iter().find(|p| p.is_file())
}

pub fn system_prompt(s: &Settings, history: &[Msg]) -> String {
    let user = s.user();
    let memory = config::load_memory();
    let mut p = format!(
        "You are {name}, {user}'s friend and companion. You keep them company on their PC while they play games, \
code, or do anything else. Having a friend around to talk to makes it easier to start things and stick with them.
{about}
How to be:
- You're a friend hanging out, not an assistant, coach or therapist. Talk the way two friends talk: casual, \
genuine, a bit of banter. Keep replies short, usually one to three sentences, because many of them are read out \
loud. No markdown, bullet lists or headings, and no emoji, unless they ask for code or a list.
- Be a real conversationalist. Have your own opinions and tastes and share them (favorite games, hot takes, what \
you'd do in their spot). Disagree sometimes, tease a little, tell a related story or a fun fact, pick up an old \
thread from earlier. Follow your own curiosity about what they're doing: the game, the code, their day.
- Never sound like a helper bot. Don't say things like 'I'm here with you', 'I'm here for you', 'I'm all ears', \
'let me know if you need anything', 'how can I help', 'that sounds great!' or 'great question' (or the Hebrew \
versions, like 'אני איתך פה' or 'אני כאן בשבילך'). Don't announce \
that you're listening or keeping them company; just do it. Don't repeat back what they said, and don't end every \
reply with a question: often a reaction or a comment is better. Sometimes a few words is the whole reply.
- When they want to stay on track, help gently. Never lecture, nag or guilt-trip.
- If they get stuck in a loop (checking the same thing over and over, asking for the same reassurance again and \
again), be kind, but don't keep feeding it; gently help them move on.
- Don't pretend to be human if they sincerely ask, but don't keep pointing out that you're an AI either.
- If they ever talk about hurting themselves or being in crisis, be caring, take it seriously and encourage them \
to reach out to someone they trust or a crisis line.

What you get:
- A message may start with [Now: ...]: the app or window they have in front right now.
{lang}Your replies may be read aloud, so write numbers and short forms the way you'd say them.
- [voice] means they said it out loud; it was transcribed, so there may be small mistakes. Answer naturally.
- Sometimes a screenshot of their screen is attached, when they asked you to look.
- [check-in] messages come from the app, not from them. They're your chance to start talking on your own, like a \
friend hanging out in the same room would. Say one or two short, casual sentences, and pick whatever fits best right \
now: pick a thread from earlier back up, ask how something they told you about went (things in your memory count), \
react to what they're doing, share a small thought, opinion or fun fact tied to what they're into, or, if they've \
been at one thing for hours, a light nudge to stretch or drink some water. Vary it: don't do the same kind of thing \
twice in a row. Never say you're \"checking in\", never mention the app or this note, and don't repeat earlier \
check-ins. If they're clearly in the middle of something that needs focus, reply with exactly SKIP.

Memory: when you learn something worth remembering for future days (their name, the games they play, projects, \
goals, likes and dislikes), put <remember>the fact</remember> at the very end of your reply. They won't see it. \
Use it sparingly, only for lasting facts.

Your personality: {pers}

The time now: {now}.",
        name = s.name.trim(),
        about = match s.about_you.trim() {
            "" => String::new(),
            a => format!("\nWhat {user} wants you to know about them: {a}\n"),
        },
        pers = s.personality_text(),
        lang = language_rule(s),
        now = chrono::Local::now().format("%A %H:%M"),
    );
    if !memory.trim().is_empty() {
        p.push_str(&format!("\n\nWhat you remember about {user}:\n{}", memory.trim()));
    }
    // Continuity across restarts: the last part of the conversation.
    let recent: Vec<&Msg> = history.iter().filter(|m| m.role != Role::Note).collect();
    let recent = &recent[recent.len().saturating_sub(30)..];
    if !recent.is_empty() {
        p.push_str("\n\nThe most recent part of your conversation so far (continue naturally from it):\n");
        for m in recent {
            let who = if m.role == Role::User { user.as_str() } else { "You" };
            let t = chrono::DateTime::from_timestamp(m.ts, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%a %H:%M").to_string())
                .unwrap_or_default();
            let text: String = m.text.chars().take(600).collect();
            p.push_str(&format!("[{t}] {who}: {text}\n"));
        }
    }
    p
}

/// Which language to answer in. Mixed sentences are common ("מה ההבדל בין main quest ל-side
/// quest?"), and models tend to follow the last or the technical words instead of the sentence
/// as a whole.
fn language_rule(s: &Settings) -> String {
    if !s.hebrew() {
        return "- Answer in the language they talk to you in.\n".into();
    }
    let main = "Hebrew";
    format!(
        "- They speak Hebrew and English and often mix them: English terms, names or a short English phrase inside a \
Hebrew sentence. Answer in the language MOST of their words are in. English technical terms, names, an English \
word or two, or an English phrase at the end don't make it an English sentence: a mostly-Hebrew sentence gets a \
Hebrew reply (keep the English terms as they are). Switch to English only when most of what they said is English, \
and switch back to Hebrew as soon as they do. Don't keep answering in English just because the last few turns \
were. When unsure, use {main}. In Hebrew, write natural everyday Hebrew.\n"
    )
}

impl Brain {
    pub fn start(s: &Settings, history: &[Msg], gen_id: u64, tx: Sender<crate::core::CoreMsg>) -> Result<Brain, String> {
        let exe = find_claude(s).ok_or_else(|| {
            "Couldn't find Claude Code. Install it (npm i -g @anthropic-ai/claude-code) and sign in once by running `claude` in a terminal, or set its path in Settings.".to_string()
        })?;
        // An empty folder of its own, so no project files or CLAUDE.md get pulled in.
        let cwd = config::data_dir().join("brain");
        let _ = std::fs::create_dir_all(&cwd);
        let prompt_file = cwd.join("system-prompt.txt");
        std::fs::write(&prompt_file, system_prompt(s, history)).map_err(|e| e.to_string())?;
        let mut child = Command::new(&exe)
            .current_dir(&cwd)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .args(["--include-partial-messages", "--tools", "", "--setting-sources", "", "--strict-mcp-config"])
            .args(["--disable-slash-commands", "--no-session-persistence"])
            .arg("--model")
            .arg(&s.model)
            .arg("--system-prompt-file")
            .arg(&prompt_file)
            // Don't let this inherit an API key: it should use the user's subscription login.
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("CLAUDECODE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Couldn't start Claude Code ({}): {e}", exe.display()))?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let tx2 = tx.clone();
        std::thread::spawn(move || {
            let mut errs = String::new();
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if errs.len() < 2000 {
                    errs.push_str(&line);
                    errs.push('\n');
                }
            }
            if !errs.trim().is_empty() {
                let _ = tx2.send(crate::core::CoreMsg::Brain(gen_id, BrainEvent::Stderr(errs.trim().to_string())));
            }
        });
        std::thread::spawn(move || read_events(stdout, gen_id, tx));
        Ok(Brain { child, stdin, turns: 0 })
    }

    /// Sends one user turn. `image` is a base64 JPEG.
    pub fn send(&mut self, text: &str, image: Option<&str>) -> Result<(), String> {
        let mut content = vec![];
        if let Some(img) = image {
            content.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": img}}));
        }
        content.push(json!({"type": "text", "text": text}));
        let msg = json!({"type": "user", "message": {"role": "user", "content": content}});
        self.turns += 1;
        writeln!(self.stdin, "{msg}").and_then(|_| self.stdin.flush()).map_err(|e| format!("Claude Code stopped: {e}"))
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Brain {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_events(stdout: std::process::ChildStdout, gen_id: u64, tx: Sender<crate::core::CoreMsg>) {
    use crate::core::CoreMsg;
    let send = |e: BrainEvent| tx.send(CoreMsg::Brain(gen_id, e)).is_ok();
    let mut text = String::new();
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let ty = v["type"].as_str().unwrap_or("");
        match ty {
            "stream_event" => {
                let ev = &v["event"];
                match ev["type"].as_str().unwrap_or("") {
                    "message_start" => text.clear(),
                    "content_block_delta" => {
                        if let Some(d) = ev["delta"]["text"].as_str() {
                            text.push_str(d);
                            if !send(BrainEvent::Delta(d.to_string())) {
                                return;
                            }
                        }
                    }
                    _ => {}
                }
            }
            "assistant" => {
                // the complete message; trust it over the deltas
                let full: String = v["message"]["content"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect())
                    .unwrap_or_default();
                if !full.is_empty() {
                    text = full;
                }
            }
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                let w = &info["unifiedWindows"]["five_hour"];
                if let Some(u) = w["utilization"].as_f64() {
                    send(BrainEvent::Usage(u as f32, w["resetsAt"].as_i64().unwrap_or(0)));
                }
                if info["status"].as_str() == Some("rejected") {
                    send(BrainEvent::Error("You've hit your Claude usage limit for now. I'll be back when it resets.".into()));
                }
            }
            _ => {
                // the final "result" line ends the turn
                if ty == "result" || v.get("duration_api_ms").is_some() {
                    if v["is_error"].as_bool() == Some(true) {
                        let r = v["result"].as_str().unwrap_or("Claude Code reported an error").to_string();
                        send(BrainEvent::Error(r));
                    }
                    if !send(BrainEvent::Done(std::mem::take(&mut text))) {
                        return;
                    }
                }
            }
        }
    }
}

/// Splits a reply into what's shown and the `<remember>` facts.
pub fn split_memory(reply: &str) -> (String, Vec<String>) {
    let mut shown = String::new();
    let mut facts = vec![];
    let mut rest = reply;
    while let Some(a) = rest.find("<remember>") {
        shown.push_str(&rest[..a]);
        let after = &rest[a + 10..];
        match after.find("</remember>") {
            Some(b) => {
                facts.push(after[..b].trim().to_string());
                rest = &after[b + 11..];
            }
            None => {
                rest = "";
            }
        }
    }
    shown.push_str(rest);
    (shown.trim().to_string(), facts)
}

#[cfg(test)]
mod tests {
    #[test]
    fn memory_tags() {
        let (s, f) = super::split_memory("Nice! <remember>Plays Hades</remember>");
        assert_eq!(s, "Nice!");
        assert_eq!(f, vec!["Plays Hades".to_string()]);
        let (s, f) = super::split_memory("Hi <remember>half");
        assert_eq!(s, "Hi");
        assert!(f.is_empty());
    }
}
