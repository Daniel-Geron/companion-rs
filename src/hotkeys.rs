//! Global hotkeys (work while a game or editor has focus) via RegisterHotKey.

use crate::core::CoreMsg;
use std::sync::mpsc::Sender;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const TALK: i32 = 1;
pub const SHOW: i32 = 2;

const WM_APP_REGISTER: u32 = WM_APP + 1;

/// "Ctrl+Alt+Space" -> (modifiers, virtual key).
pub fn parse(s: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut vk = None;
    for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            "" => {}
            k => vk = Some(key_code(k)?),
        }
    }
    vk.map(|v| (mods, v))
}

fn key_code(k: &str) -> Option<u32> {
    let b = k.as_bytes();
    if b.len() == 1 && (b[0].is_ascii_alphanumeric()) {
        return Some(b[0].to_ascii_uppercase() as u32);
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(VK_F1 as u32 + n - 1);
        }
    }
    Some(match k {
        "space" => VK_SPACE,
        "pause" => VK_PAUSE,
        "insert" | "ins" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" => VK_NEXT,
        "scrolllock" => VK_SCROLL,
        "`" | "backquote" => VK_OEM_3,
        "numpad0" => VK_NUMPAD0,
        "numpad1" => VK_NUMPAD1,
        "numpad2" => VK_NUMPAD2,
        "numpad3" => VK_NUMPAD3,
        "numpad4" => VK_NUMPAD4,
        "numpad5" => VK_NUMPAD5,
        "numpad6" => VK_NUMPAD6,
        "numpad7" => VK_NUMPAD7,
        "numpad8" => VK_NUMPAD8,
        "numpad9" => VK_NUMPAD9,
        _ => return None,
    } as u32)
}

pub struct Hotkeys {
    thread_id: u32,
    keys: std::sync::Arc<std::sync::Mutex<(String, String)>>,
}

impl Hotkeys {
    /// Starts the hotkey thread. It reports failures as `CoreMsg::HotkeyError`.
    pub fn start(talk: String, show: String, tx: Sender<CoreMsg>) -> Hotkeys {
        let (idtx, idrx) = std::sync::mpsc::channel();
        let keys = std::sync::Arc::new(std::sync::Mutex::new((talk, show)));
        let k2 = keys.clone();
        std::thread::spawn(move || unsafe {
            let _ = idtx.send(GetCurrentThreadId());
            let register = |tx: &Sender<CoreMsg>| {
                UnregisterHotKey(std::ptr::null_mut(), TALK);
                UnregisterHotKey(std::ptr::null_mut(), SHOW);
                let (talk, show) = k2.lock().unwrap().clone();
                let mut errs = vec![];
                for (id, s) in [(TALK, talk), (SHOW, show)] {
                    if s.trim().is_empty() {
                        continue;
                    }
                    match parse(&s) {
                        Some((m, vk)) => {
                            if RegisterHotKey(std::ptr::null_mut(), id, m | MOD_NOREPEAT, vk) == 0 {
                                errs.push(format!("{s} is already used by another app"));
                            }
                        }
                        None => errs.push(format!("\"{s}\" isn't a hotkey I understand")),
                    }
                }
                let _ = tx.send(CoreMsg::HotkeyError(errs.join("; ")));
            };
            register(&tx);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    let _ = tx.send(CoreMsg::Hotkey(msg.wParam as i32));
                } else if msg.message == WM_APP_REGISTER {
                    register(&tx);
                }
            }
        });
        let thread_id = idrx.recv().unwrap_or(0);
        Hotkeys { thread_id, keys }
    }

    pub fn update(&self, talk: &str, show: &str) {
        *self.keys.lock().unwrap() = (talk.to_string(), show.to_string());
        unsafe { PostThreadMessageW(self.thread_id, WM_APP_REGISTER, 0, 0) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse() {
        assert!(super::parse("Ctrl+Alt+Space").is_some());
        assert!(super::parse("ctrl+shift+f9").is_some());
        assert!(super::parse("Ctrl+Nope").is_none());
    }
}
