//! What the user is doing: the app in front, and a screenshot when they ask the companion to look.

use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Our own main window (set once it exists).
pub static OWN_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Front {
    pub title: String,
    pub exe: String,
    pub hwnd: isize,
}

impl Front {
    /// "Hades II (Hades2)" style description for the prompt.
    pub fn describe(&self) -> String {
        let exe = self.exe.trim_end_matches(".exe").trim_end_matches(".EXE");
        match (self.title.trim().is_empty(), exe.is_empty()) {
            (true, true) => "unknown".into(),
            (true, false) => exe.into(),
            (false, true) => self.title.trim().into(),
            (false, false) => format!("{} ({exe})", self.title.trim()),
        }
    }
}

fn wide_to_string(w: &[u16]) -> String {
    String::from_utf16_lossy(w)
}

/// The last window in front that wasn't ours, for screenshots taken while they're in our window.
static LAST_FRONT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The window they're working in: the one in front, or the last one before they clicked ours.
pub fn working_window() -> isize {
    foreground().map_or_else(|| LAST_FRONT.load(Ordering::Relaxed), |f| f.hwnd)
}

/// The window in front, unless it's ours or the desktop.
pub fn foreground() -> Option<Front> {
    let f = foreground_raw();
    if let Some(f) = &f {
        LAST_FRONT.store(f.hwnd, Ordering::Relaxed);
    }
    f
}

fn foreground_raw() -> Option<Front> {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_null() {
            return None;
        }
        let own = OWN_HWND.load(Ordering::Relaxed);
        if own != 0 && h as isize == own {
            return None;
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        let title = wide_to_string(&buf[..n.max(0) as usize]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == std::process::id() {
            return None;
        }
        let mut exe = String::new();
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !p.is_null() {
            let mut b = [0u16; 1024];
            let mut len = b.len() as u32;
            if QueryFullProcessImageNameW(p, 0, b.as_mut_ptr(), &mut len) != 0 {
                let full = wide_to_string(&b[..len as usize]);
                exe = full.rsplit('\\').next().unwrap_or("").to_string();
            }
            CloseHandle(p);
        }
        let low = exe.to_lowercase();
        if low == "explorer.exe" && (title.is_empty() || title == "Program Manager") {
            return Some(Front { title: "Desktop".into(), exe, hwnd: h as isize });
        }
        if matches!(low.as_str(), "searchhost.exe" | "shellexperiencehost.exe" | "startmenuexperiencehost.exe" | "lockapp.exe") {
            return None;
        }
        Some(Front { title, exe, hwnd: h as isize })
    }
}

/// A JPEG (base64) of the monitor showing `hwnd` (or the main monitor), at most 1568 px wide.
pub fn screenshot(hwnd: isize) -> Option<String> {
    screenshot_sized(hwnd, 1568)
}

pub fn screenshot_sized(hwnd: isize, max_w: usize) -> Option<String> {
    let (rgb, w, h) = capture(hwnd, max_w)?;
    let mut out = vec![];
    let enc = jpeg_encoder::Encoder::new(&mut out, 78);
    enc.encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb).ok()?;
    use base64::Engine;
    Some(base64::engine::general_purpose::STANDARD.encode(&out))
}

fn capture(hwnd: isize, max_w: usize) -> Option<(Vec<u8>, usize, usize)> {
    unsafe {
        let mon = if hwnd != 0 {
            MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromPoint(windows_sys::Win32::Foundation::POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return None;
        }
        let RECT { left, top, right, bottom } = mi.rcMonitor;
        let (sw, sh) = ((right - left) as usize, (bottom - top) as usize);
        if sw == 0 || sh == 0 {
            return None;
        }
        let scale = (max_w as f32 / sw as f32).min(1.0);
        let (w, h) = (((sw as f32 * scale) as usize).max(1), ((sh as f32 * scale) as usize).max(1));
        let screen = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w as i32, h as i32);
        let old = SelectObject(mem, bmp);
        SetStretchBltMode(mem, HALFTONE);
        let ok = StretchBlt(mem, 0, 0, w as i32, h as i32, screen, left, top, sw as i32, sh as i32, SRCCOPY) != 0;
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w as i32;
        bi.bmiHeader.biHeight = -(h as i32);
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let mut px = vec![0u8; w * h * 4];
        let got = ok && GetDIBits(mem, bmp, 0, h as u32, px.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS) != 0;
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        if !got {
            return None;
        }
        let mut rgb = Vec::with_capacity(w * h * 3);
        for p in px.chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        Some((rgb, w, h))
    }
}

/// Brings our window to the front, or minimizes it if it's already in front.
pub fn toggle_own_window() {
    unsafe {
        let h = OWN_HWND.load(Ordering::Relaxed) as HWND;
        if h.is_null() {
            return;
        }
        if GetForegroundWindow() == h && IsIconic(h) == 0 {
            ShowWindow(h, SW_MINIMIZE);
        } else {
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            } else {
                ShowWindow(h, SW_SHOW);
            }
            SetForegroundWindow(h);
        }
    }
}

pub fn set_topmost(on: bool) {
    unsafe {
        let h = OWN_HWND.load(Ordering::Relaxed) as HWND;
        if h.is_null() {
            return;
        }
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        SetWindowPos(h, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Finds our main window among this process's top-level windows.
pub fn find_own_window() {
    unsafe extern "system" fn cb(h: HWND, _: isize) -> i32 {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == std::process::id() && IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
                OWN_HWND.store(h as isize, Ordering::Relaxed);
                return 0;
            }
            1
        }
    }
    if OWN_HWND.load(Ordering::Relaxed) == 0 {
        unsafe { EnumWindows(Some(cb), 0) };
    }
}

/// Does the user want the companion to look at the screen?
pub fn wants_look(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "look at", "take a look", "see this", "see that", "my screen", "on screen", "on the screen", "what do you see",
        "what do you think of this", "check this out", "check out this", "can you see", "look here", "what's this",
        "what is this", "see what i", "this error", "this boss", "have a look",
        // Hebrew
        "תסתכל", "תסתכלי", "תראה את", "תראי את", "המסך שלי", "במסך", "על המסך", "מה אתה רואה", "אתה רואה את",
        "את רואה את", "מה כתוב", "תקרא לי", "תקראי לי", "שסימנתי", "מה זה פה", "מה זה כאן",
    ]
    .iter()
    .any(|k| t.contains(k))
}

/// A follow-up that points at something on screen ("and this?", "ופה?"), which right after
/// a look request means: look again.
pub fn points_at(text: &str) -> bool {
    let t = text.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    words.iter().any(|w| {
        matches!(*w, "this" | "that" | "here" | "these" | "פה" | "כאן" | "ופה" | "וכאן" | "זה" | "וזה" | "הזה" | "הזאת" | "מכאן" | "מפה")
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn look() {
        assert!(super::wants_look("hey, look at this boss"));
        assert!(!super::wants_look("I'm looking forward to it"));
        assert!(super::wants_look("אתה רואה את המסך שלי?"));
        assert!(super::wants_look("מה כתוב כאן במה שסימנתי כרגע?"));
        assert!(super::points_at("אוקיי, ופה?"));
        assert!(super::points_at("and this one?"));
        assert!(!super::points_at("I'm tired"));
    }
}
