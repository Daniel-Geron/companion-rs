//! `--demo`: canned replies instead of Claude, for screenshots and UI tests (no sign-in needed).

use crate::brain::BrainEvent;
use crate::config::{Msg, Role};
use crate::core::{CoreMsg, Status};
use std::sync::mpsc::Sender;

/// `COMPANION_DEMO_STATUS=speaking|listening|muted` pretends to be in a call, for screenshots.
pub fn fake_status() -> Option<Status> {
    match std::env::var("COMPANION_DEMO_STATUS").ok()?.as_str() {
        "speaking" => Some(Status::Speaking),
        "listening" => Some(Status::Listening),
        "muted" => Some(Status::Muted),
        _ => None,
    }
}

pub fn reply(prompt: &str, gen_id: u64, tx: Sender<CoreMsg>) {
    let p = prompt.to_lowercase();
    let text = if p.contains("[check-in]") {
        "Hey, still going strong? How's the run looking?"
    } else if p.contains("boss") {
        "Ooh, that boss is brutal. Watch for the slam after the second phase, then go all in. You've got this!"
    } else if p.contains("code") || p.contains("bug") {
        "Want to talk it through? Sometimes just saying what the code should do out loud makes the bug jump out."
    } else {
        "I'm here! What are we doing today, gaming or coding?"
    }
    .to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(700));
        for w in text.split_inclusive(' ') {
            if tx.send(CoreMsg::Brain(gen_id, BrainEvent::Delta(w.to_string()))).is_err() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(45));
        }
        let _ = tx.send(CoreMsg::Brain(gen_id, BrainEvent::Usage(0.23, 0)));
        let _ = tx.send(CoreMsg::Brain(gen_id, BrainEvent::Done(text)));
    });
}

pub fn history() -> Vec<Msg> {
    let mut v = vec![];
    let now = chrono::Utc::now().timestamp();
    let mut add = |role, text: &str, ago: i64, voice: bool, looked: bool| {
        let mut m = Msg::new(role, text);
        m.ts = now - ago;
        m.voice = voice;
        m.looked = looked;
        v.push(m);
    };
    if crate::config::Settings::load().hebrew() {
        add(Role::User, "טוב, סוף סוף מתחיל לעבוד על הפרויקט", 1500, true, false);
        add(Role::Buddy, "יפה, הגיע הזמן! מה הדבר הכי קטן שאפשר לסגור ראשון?", 1495, false, false);
        add(Role::User, "לתקן את הבאג ב-login, תסתכל רגע על המסך", 900, true, true);
        add(Role::Buddy, "רואה את זה. אתה קורא ל-refresh לפני שה-token נשמר, תחליף ביניהם.", 895, false, false);
        add(Role::User, "עובד!! that was way easier than I thought", 300, true, false);
        add(Role::Buddy, "Told you. זה תמיד השורה שלא חושדים בה.", 298, false, false);
        return v;
    }
    add(Role::User, "ok starting a new run, wish me luck", 1500, true, false);
    add(Role::Buddy, "Good luck! Which weapon are you going with this time?", 1495, false, false);
    add(Role::User, "the bow again. look at this room though", 900, true, true);
    add(Role::Buddy, "Whoa, that's a lot of enemies. Clear the archers on the left first, they'll chip you down otherwise.", 895, false, false);
    add(Role::User, "made it!! got the boon I wanted", 300, false, false);
    add(Role::Buddy, "Yesss, nice! That build is going to be so strong.", 298, false, false);
    v
}
