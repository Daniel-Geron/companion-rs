//! The chat window.

use crate::bidi;
use crate::config::{self, MODELS, Msg, PERSONALITIES, Role, Settings, VOICES};
use crate::core::{CoreMsg, Shared, Status};
use crate::theme::{self, Pal, bold, font, icon};
use egui::{Align, Color32, CornerRadius, Frame, Key, Layout, Margin, Modifiers, RichText, Sense, Stroke, Vec2, pos2, vec2};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(PartialEq)]
enum Page {
    Chat,
    Settings,
    Crop,
}

pub struct App {
    shared: Arc<Mutex<Shared>>,
    tx: Sender<CoreMsg>,
    s: Settings,
    input: String,
    look_next: bool,
    page: Page,
    memory: String,
    memory_saved: bool,
    confirm_clear: Option<Instant>,
    topmost: Option<bool>,
    title: String,
    pal: Pal,
    azure_key_input: String,
    azure_has_key: bool,
    azure_msg: String,
    gemini_key_input: String,
    gemini_has_key: bool,
    gemini_msg: String,
    /// (file it was loaded from, texture)
    avatar_tex: Option<(String, egui::TextureHandle)>,
    /// The Open dialog's answer, once it's closed.
    avatar_pick: Arc<Mutex<Option<Option<std::path::PathBuf>>>>,
    picking: bool,
    avatar_msg: String,
    /// The crop editor: the whole picture, and the square being chosen.
    crop_tex: Option<egui::TextureHandle>,
    crop: crate::avatar::Crop,
    /// When the memory box was last refreshed from the file (the memory keeper may change it).
    memory_checked: Instant,
}

impl App {
    pub fn new(ctx: &egui::Context, demo: bool) -> App {
        theme::setup_fonts(ctx);
        theme::setup_style(ctx);
        if demo {
            match std::env::var("COMPANION_DEMO_THEME").as_deref() {
                Ok("dark") => ctx.set_theme(egui::Theme::Dark),
                Ok("light") => ctx.set_theme(egui::Theme::Light),
                _ => {}
            }
        }
        let (shared, tx) = crate::core::start(ctx.clone(), demo);
        if demo {
            shared.lock().unwrap().msgs = crate::demo::history();
        }
        App {
            shared,
            tx,
            s: Settings::load(),
            input: String::new(),
            look_next: false,
            page: Page::Chat,
            memory: String::new(),
            memory_saved: true,
            memory_checked: Instant::now(),
            confirm_clear: None,
            topmost: None,
            title: String::new(),
            pal: theme::pal(true),
            azure_key_input: String::new(),
            azure_has_key: false,
            azure_msg: String::new(),
            gemini_key_input: String::new(),
            gemini_has_key: crate::gemini::load_key().is_some(),
            gemini_msg: String::new(),
            avatar_tex: None,
            avatar_pick: Arc::new(Mutex::new(None)),
            picking: false,
            avatar_msg: String::new(),
            crop_tex: None,
            crop: Default::default(),
        }
    }

    fn send(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        let look = self.look_next || crate::context::wants_look(&text);
        let _ = self.tx.send(CoreMsg::Send { text, look });
        self.input.clear();
        self.look_next = false;
    }

    fn save_settings(&mut self) {
        let _ = self.tx.send(CoreMsg::Settings(self.s.clone()));
    }
}

impl crate::backend::App for App {
    fn logic(&mut self, ctx: &egui::Context) {
        crate::context::find_own_window();
        if self.topmost != Some(self.s.always_on_top) && crate::context::OWN_HWND.load(Ordering::Relaxed) != 0 {
            crate::context::set_topmost(self.s.always_on_top);
            self.topmost = Some(self.s.always_on_top);
        }
        let focused = ctx.input(|i| i.focused);
        let unread = {
            let mut sh = self.shared.lock().unwrap();
            if focused {
                sh.unread = false;
            }
            sh.unread
        };
        let name = if self.s.name.trim().is_empty() { "Companion".to_string() } else { self.s.name.trim().to_string() };
        let title = if unread { format!("\u{2022} {name}") } else { name };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.pal = theme::pal(ctx.global_style().visuals.dark_mode);
        let pal = self.pal;
        egui::Panel::top("top")
            .frame(Frame::new().fill(pal.side).inner_margin(Margin { left: 12, right: 10, top: 10, bottom: 8 }))
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| self.top_bar(ui));
        match self.page {
            Page::Chat => {
                egui::Panel::bottom("input")
                    .frame(Frame::new().fill(pal.side).inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 8 }))
                    .show_separator_line(false)
                    .resizable(false)
                    .show(ui, |ui| {
                        if self.call_mode() {
                            self.call_bar(ui)
                        } else {
                            self.input_bar(ui)
                        }
                    });
                egui::CentralPanel::no_frame()
                    .frame(Frame::new().fill(pal.side).inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 0 }))
                    .show(ui, |ui| {
                        Frame::new().fill(pal.bg).corner_radius(CornerRadius::same(16)).inner_margin(Margin::same(4)).show(ui, |ui| {
                            ui.set_min_size(ui.available_size());
                            if self.s.talk_view {
                                self.talk_view(ui);
                            } else {
                                self.chat(ui);
                            }
                        });
                    });
            }
            Page::Settings | Page::Crop => {
                egui::CentralPanel::no_frame()
                    .frame(Frame::new().fill(pal.side).inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 10 }))
                    .show(ui, |ui| {
                        Frame::new().fill(pal.bg).corner_radius(CornerRadius::same(16)).inner_margin(Margin::same(14)).show(ui, |ui| {
                            ui.set_min_size(ui.available_size());
                            if self.page == Page::Crop {
                                self.crop_page(ui);
                            } else {
                                self.settings_page(ui);
                            }
                        });
                    });
            }
        }
        let status = self.shared.lock().unwrap().status;
        if matches!(status, Status::Listening | Status::Speaking | Status::Thinking | Status::Transcribing) {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }

    fn on_exit(&mut self) {
        self.s.save();
    }
}

// ------------------------------------------------------------------ top bar

/// The halo around a mic button while it listens: grows with their voice, and gets a bright
/// ring while they're actually talking, so it's obvious at a glance that it hears them.
fn mic_halo(p: &egui::Painter, center: egui::Pos2, r: f32, level: f32, color: Color32) {
    let reach = r * 0.9 * level;
    for (i, a) in [(3.0, 0.10), (2.0, 0.16), (1.0, 0.26)] {
        p.circle_filled(center, r + 2.0 + reach * i / 3.0, color.gamma_multiply(a * (0.4 + 0.6 * level)));
    }
    if level > crate::voice::TALKING {
        let k = ((level - crate::voice::TALKING) / (1.0 - crate::voice::TALKING)).min(1.0);
        p.circle_stroke(center, r + 2.0 + reach * 0.55, Stroke::new(2.0 + 2.0 * k, color.gamma_multiply(0.55 + 0.45 * k)));
    }
}

impl App {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let (status, front, demo) = {
            let sh = self.shared.lock().unwrap();
            (sh.status, sh.front.clone(), sh.demo)
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            let t = ui.input(|i| i.time) as f32;
            let p = ui.painter();
            let pulse = match status {
                Status::Speaking => 2.0 + (t * 7.0).sin().abs() * 3.0,
                Status::Listening => 2.0 + f32::from_bits(self.shared.lock().unwrap().level.load(Ordering::Relaxed)) * 11.0,
                _ => 0.0,
            };
            if pulse > 0.0 {
                let c = if status == Status::Listening { pal.listen } else { pal.accent };
                p.circle_filled(rect.center(), 17.0 + pulse, c.gamma_multiply(0.35));
            }
            let p = p.clone();
            self.face(&p, rect.center(), 17.0);
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.add_space(1.0);
                let name = if self.s.name.trim().is_empty() { "Companion" } else { self.s.name.trim() };
                ui.label(RichText::new(name).font(bold(16.0)).color(pal.text));
                let sharing = self.shared.lock().unwrap().sharing;
                let line = match status {
                    Status::Listening if self.s.gemini() && sharing => "Listening \u{00b7} seeing your screen".to_string(),
                    Status::Listening if self.s.gemini() => "Listening".to_string(),
                    Status::Connecting => "Connecting to Gemini\u{2026}".to_string(),
                    Status::Muted => "Mic muted".to_string(),
                    Status::Idle if self.s.gemini() && !demo => "Not connected".to_string(),
                    Status::Listening => "Listening\u{2026}".to_string(),
                    Status::Transcribing => "Got it, one sec\u{2026}".to_string(),
                    Status::Thinking => "Thinking\u{2026}".to_string(),
                    Status::Speaking => "Talking".to_string(),
                    Status::Idle if demo => "Demo mode".to_string(),
                    Status::Idle if self.s.share_app && !front.is_empty() => format!("Hanging out \u{00b7} {}", short(&front, 34)),
                    Status::Idle => "Here with you".to_string(),
                };
                let problem = matches!(status, Status::Connecting | Status::Idle);
                if !self.call_mode() || problem {
                    ui.label(RichText::new(line).font(font(12.0)).color(pal.dim));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.page == Page::Chat {
                    let tv = self.s.talk_view;
                    let toggle = if tv { icon::CHAT } else { icon::PERSON };
                    if icon_button(ui, toggle, false, pal)
                        .on_hover_text(if tv { "Show the chat" } else { "Talk mode: hide the chat, just show me" })
                        .clicked()
                    {
                        self.s.talk_view = !tv;
                        self.save_settings();
                    }
                }
                if self.page == Page::Chat {
                    if icon_button(ui, icon::SETTINGS, false, pal).on_hover_text("Settings").clicked() {
                        self.memory = config::load_memory();
                        self.memory_saved = true;
                        self.azure_has_key = crate::azure::load_key().is_some();
                        self.azure_msg.clear();
                        self.page = Page::Settings;
                    }
                }
                let pin = self.s.always_on_top;
                if icon_button(ui, if pin { icon::UNPIN } else { icon::PIN }, pin, pal)
                    .on_hover_text(if pin { "Stop keeping on top" } else { "Keep on top of other windows" })
                    .clicked()
                {
                    self.s.always_on_top = !pin;
                    self.save_settings();
                }
                let sp = self.s.speak_replies;
                if icon_button(ui, if sp { icon::VOLUME } else { icon::MUTE }, false, pal)
                    .on_hover_text(if sp { "Replies are read out loud (click to mute)" } else { "Replies are text only (click to hear them)" })
                    .clicked()
                {
                    self.s.speak_replies = !sp;
                    if sp {
                        let _ = self.tx.send(CoreMsg::StopSpeaking);
                    }
                    self.save_settings();
                }
            });
        });
    }
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}\u{2026}", s.chars().take(n).collect::<String>()) }
}

fn icon_button(ui: &mut egui::Ui, glyph: &str, on: bool, pal: Pal) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    let bg = if on {
        pal.accent_soft
    } else if resp.hovered() {
        pal.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().circle_filled(rect.center(), 16.0, bg);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, glyph, font(15.0), if on { pal.accent } else { pal.text });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ------------------------------------------------------------------ chat

impl App {
    fn chat(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let (msgs, partial, status, user_partial) = {
            let sh = self.shared.lock().unwrap();
            let start = sh.msgs.len().saturating_sub(150);
            (sh.msgs[start..].to_vec(), sh.partial.clone(), sh.status, sh.user_partial.clone())
        };
        egui::ScrollArea::vertical().id_salt("chat").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.add_space(8.0);
            if msgs.is_empty() && partial.is_empty() {
                self.empty_state(ui);
            }
            let mut last_day = String::new();
            for (i, m) in msgs.iter().enumerate() {
                let local = chrono::DateTime::from_timestamp(m.ts, 0).map(|d| d.with_timezone(&chrono::Local));
                let day = local.map(|d| d.format("%A, %B %-d").to_string()).unwrap_or_default();
                if day != last_day {
                    ui.vertical_centered(|ui| ui.label(RichText::new(&day).font(font(11.0)).color(pal.dim)));
                    ui.add_space(4.0);
                    last_day = day;
                }
                self.bubble(ui, m, i);
            }
            if !user_partial.is_empty() {
                let mut m = Msg::new(Role::User, user_partial);
                m.ts = 0;
                self.bubble(ui, &m, usize::MAX);
            }
            if !partial.is_empty() {
                let mut m = Msg::new(Role::Buddy, partial);
                m.ts = 0;
                self.bubble(ui, &m, usize::MAX);
            } else if status == Status::Thinking {
                self.typing(ui);
            }
            ui.add_space(8.0);
        });
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            let name = if self.s.name.trim().is_empty() { "your companion" } else { self.s.name.trim() };
            ui.label(RichText::new(format!("Hi! I'm {name}.")).font(bold(20.0)).color(pal.text));
            ui.add_space(6.0);
            let talk = if self.s.talk_hotkey.trim().is_empty() { "the mic button".to_string() } else { self.s.talk_hotkey.clone() };
            for line in [
                "I'll keep you company while you game, code, or whatever you're up to.".to_string(),
                if self.s.gemini() {
                    "Just talk, I'm listening (mute me with the mic button or your hotkey), or type below.".to_string()
                } else {
                    format!("Talk to me with {talk} (it works inside games too), or type below.")
                },
                "Say \"look at this\" and I'll take a look at your screen.".to_string(),
            ] {
                ui.label(RichText::new(line).font(font(13.0)).color(pal.dim));
            }
        });
    }

    fn typing(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
        let b = egui::Rect::from_min_size(rect.min + vec2(8.0, 2.0), vec2(58.0, 32.0));
        ui.painter().rect_filled(b, CornerRadius::same(14), pal.bubble);
        let t = ui.input(|i| i.time) as f32;
        for k in 0..3 {
            let y = ((t * 5.0 - k as f32 * 0.7).sin() * 2.5).min(0.0);
            ui.painter().circle_filled(pos2(b.min.x + 17.0 + k as f32 * 12.0, b.center().y + y), 3.0, pal.dim);
        }
    }

    fn bubble(&mut self, ui: &mut egui::Ui, m: &Msg, idx: usize) {
        let pal = self.pal;
        let full = ui.available_width();
        if m.role == Role::Note {
            ui.vertical_centered(|ui| {
                ui.add(egui::Label::new(RichText::new(&m.text).font(font(12.0)).color(pal.dim)).wrap());
            });
            ui.add_space(6.0);
            return;
        }
        let user = m.role == Role::User;
        let max_w = (full * 0.8).min(560.0);
        let pad = vec2(12.0, 8.0);
        let color = if user { pal.on_accent } else { pal.text };
        let g = bidi::galley(ui.painter(), &m.text, font(14.5), if user && !pal.dark { Color32::WHITE } else { color }, max_w - pad.x * 2.0, usize::MAX);
        let size = g.size() + pad * 2.0;
        let (row, resp) = ui.allocate_exact_size(vec2(full, size.y), Sense::click());
        let x = if user { row.max.x - size.x - 8.0 } else { row.min.x + 8.0 };
        let rect = egui::Rect::from_min_size(pos2(x, row.min.y), size);
        let fill = if user { pal.accent } else { pal.bubble };
        let cr = if user {
            CornerRadius { nw: 16, ne: 16, sw: 16, se: 4 }
        } else {
            CornerRadius { nw: 16, ne: 16, sw: 4, se: 16 }
        };
        ui.painter().rect_filled(rect, cr, fill);
        let inner = rect.shrink2(pad);
        ui.painter().galley(pos2(bidi::draw_x(&g, inner.min.x, inner.max.x), inner.min.y), g, color);
        resp.context_menu(|ui| {
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(m.text.clone());
                ui.close();
            }
        });
        // little line under the bubble
        if idx != usize::MAX {
            let mut meta = vec![];
            if let Some(d) = chrono::DateTime::from_timestamp(m.ts, 0) {
                meta.push(d.with_timezone(&chrono::Local).format("%H:%M").to_string());
            }
            if m.voice {
                meta.push("said out loud".into());
            }
            if m.looked {
                meta.push("shared your screen".into());
            }
            if m.checkin {
                meta.push("checked in".into());
            }
            let txt = meta.join(" \u{00b7} ");
            let g = ui.painter().layout_no_wrap(txt, font(10.5), pal.dim);
            let (r, _) = ui.allocate_exact_size(vec2(full, g.size().y + 2.0), Sense::hover());
            let gx = if user { r.max.x - g.size().x - 10.0 } else { r.min.x + 10.0 };
            ui.painter().galley(pos2(gx, r.min.y + 1.0), g, pal.dim);
        }
        ui.add_space(6.0);
    }

    // -------------------------------------------------------------- input

    fn input_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let (status, voice_ready, setup, hint, hk_err, usage, level, sharing, live_stopped) = {
            let sh = self.shared.lock().unwrap();
            let hint = sh.hint.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(6)).map(|(h, _)| h.clone());
            (
                sh.status,
                sh.voice_ready,
                sh.setup.clone(),
                hint,
                sh.hotkey_error.clone(),
                sh.usage,
                f32::from_bits(sh.level.load(Ordering::Relaxed)),
                sh.sharing,
                sh.live_stopped,
            )
        };
        let gemini = self.s.gemini();
        let demo = self.shared.lock().unwrap().demo;
        if gemini && live_stopped && !self.gemini_has_key && !demo {
            Frame::new().fill(pal.accent_soft).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Connect Gemini Live").font(bold(13.5)).color(pal.text));
                hint_text(ui, pal, "Paste a Gemini API key from Google AI Studio (aistudio.google.com, \"Get API key\"). It's free and needs no card.");
                self.gemini_key_row(ui);
                if !self.gemini_msg.is_empty() {
                    ui.label(RichText::new(&self.gemini_msg).font(font(12.0)).color(pal.danger));
                }
            });
            ui.add_space(6.0);
        }
        if hint.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        if let Some((what, f)) = &setup {
            Frame::new().fill(pal.bg).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(format!("{what}\u{2026}")).font(font(13.0)).color(pal.text));
                ui.add(egui::ProgressBar::new(*f).desired_height(6.0).fill(pal.accent));
            });
            ui.add_space(6.0);
        } else if !voice_ready && !gemini && !demo {
            Frame::new().fill(pal.accent_soft).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Want to talk out loud?").font(bold(13.5)).color(pal.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Set up voice").color(pal.on_accent)).fill(pal.accent)).clicked() {
                            let _ = self.tx.send(CoreMsg::SetupVoice);
                        }
                    });
                });
                let size = if self.s.hebrew() { "about 1.4 GB (Hebrew needs a bigger model)" } else { "about 240 MB" };
                hint_text(ui, pal, &format!("One-time download of {size}. Speech recognition runs on your PC, free and private."));
            });
            ui.add_space(6.0);
        }
        if let Some(h) = hint {
            ui.label(RichText::new(h).font(font(12.0)).color(pal.dim));
        }

        // the box itself
        let mut send_now = false;
        let mut edit_resp = None;
        Frame::new().fill(pal.bg).corner_radius(CornerRadius::same(20)).stroke(Stroke::new(1.0, pal.line)).inner_margin(Margin { left: 6, right: 6, top: 4, bottom: 4 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                if gemini {
                    let eye = icon_button(ui, icon::EYE, sharing, pal).on_hover_text(if sharing {
                        "It can see your screen (a picture every 2 seconds). Click to stop."
                    } else {
                        "Let it see your screen while you talk"
                    });
                    if eye.clicked() {
                        let _ = self.tx.send(CoreMsg::ToggleShare);
                    }
                } else {
                    let eye = icon_button(ui, icon::EYE, self.look_next, pal).on_hover_text(if self.look_next {
                        "I'll look at your screen with your next message"
                    } else {
                        "Let me look at your screen with your next message"
                    });
                    if eye.clicked() {
                        self.look_next = !self.look_next;
                    }
                }
                let right_w = 90.0;
                let w = (ui.available_width() - right_w).max(60.0);
                ui.allocate_ui_with_layout(vec2(w, 32.0), Layout::top_down(Align::Min), |ui| {
                    ui.add_space(3.0);
                    let r = bidi::text_edit(ui, &mut self.input, font(14.5), true, "input", |t| {
                        t.desired_width(w)
                            .desired_rows(1)
                            .frame(Frame::NONE)
                            .hint_text("Say something\u{2026}")
                            .return_key(Some(egui::KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)))
                    });
                    if r.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                        send_now = true;
                    }
                    edit_resp = Some(r);
                });
                // mic
                let (r, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
                let p = ui.painter();
                let (fill, glyph, tip) = match status {
                    Status::Listening if gemini => (pal.listen, icon::MIC, "Listening. Click to mute."),
                    Status::Muted => (pal.dim, icon::MIC_OFF, "Muted. Click to unmute."),
                    Status::Connecting => (pal.dim, icon::MIC, "Connecting\u{2026}"),
                    Status::Idle if gemini => (pal.dim, icon::MIC, "Connect to Gemini"),
                    Status::Listening => (pal.listen, icon::MIC, "Done talking (or just stop, I'll notice)"),
                    Status::Speaking => (pal.accent, icon::STOP, "Stop talking"),
                    Status::Transcribing => (pal.dim, icon::MIC, "Working out what you said"),
                    _ => (if resp.hovered() { pal.accent } else { pal.accent.gamma_multiply(0.85) }, icon::MIC, "Talk"),
                };
                if status == Status::Listening {
                    mic_halo(p, r.center(), 18.0, level, pal.listen);
                }
                p.circle_filled(r.center(), 18.0, fill);
                p.text(r.center(), egui::Align2::CENTER_CENTER, glyph, font(16.0), Color32::WHITE);
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
                if resp.clicked() {
                    match status {
                        Status::Speaking => {
                            let _ = self.tx.send(CoreMsg::StopSpeaking);
                        }
                        Status::Transcribing => {}
                        _ => {
                            let _ = self.tx.send(CoreMsg::Talk);
                        }
                    }
                }
                if resp.secondary_clicked() && status == Status::Listening && !gemini {
                    let _ = self.tx.send(CoreMsg::CancelListening);
                }
                let can_send = !self.input.trim().is_empty();
                let send = icon_button(ui, icon::SEND, false, pal).on_hover_text("Send (Enter)");
                if send.clicked() && can_send {
                    send_now = true;
                }
            });
        });
        if send_now {
            self.send();
            if let Some(r) = edit_resp {
                r.request_focus();
            }
        }
        // footer
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let mut bits = vec![];
            if !self.s.talk_hotkey.trim().is_empty() {
                let what = if gemini { "mute" } else { "talk" };
                bits.push(format!("{} to {what}", self.s.talk_hotkey));
            }
            if !self.s.show_hotkey.trim().is_empty() {
                bits.push(format!("{} to show/hide", self.s.show_hotkey));
            }
            ui.label(RichText::new(bits.join(" \u{00b7} ")).font(font(11.0)).color(pal.dim));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if gemini {
                    ui.label(RichText::new("Gemini Live").font(font(11.0)).color(pal.dim));
                } else if let Some((u, _)) = usage {
                    ui.label(RichText::new(format!("{:.0}% of 5-hour limit", u * 100.0)).font(font(11.0)).color(pal.dim))
                        .on_hover_text("How much of your Claude subscription's current 5-hour window is used (shared with Claude Code).");
                }
            });
        });
        if !hk_err.is_empty() {
            ui.label(RichText::new(format!("Hotkey problem: {hk_err}. Change it in Settings.")).font(font(11.0)).color(pal.danger));
        }
    }
}

// ------------------------------------------------------------------ settings

impl App {
    fn settings_page(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        ui.horizontal(|ui| {
            if icon_button(ui, icon::BACK, false, pal).on_hover_text("Back to chat").clicked() {
                self.close_settings();
            }
            ui.label(RichText::new("Settings").font(bold(18.0)).color(pal.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Done").color(pal.on_accent)).fill(pal.accent)).clicked() {
                    self.close_settings();
                }
            });
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("settings").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 7.0;
            let fw = (ui.available_width() - 130.0).clamp(120.0, 320.0);
            // sliders as wide as the other controls, leaving room for their label
            ui.spacing_mut().slider_width = (fw - 110.0).max(100.0);

            section(ui, pal, "Who you're talking to");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.s.engine, "claude".to_string(), "Claude");
                ui.selectable_value(&mut self.s.engine, "gemini".to_string(), "Gemini Live");
            });
            if self.s.gemini() {
                hint_text(ui, pal, "A live voice conversation, like Gemini Live on your phone: it's always listening (mute with the mic button or your hotkey), answers in a natural voice, and you can talk over it. Uses your own free Gemini API key.");
                self.gemini_key_row(ui);
                if !self.gemini_msg.is_empty() {
                    ui.label(RichText::new(&self.gemini_msg).font(font(12.0)).color(pal.danger));
                }
                row(ui, "Voice", |ui| {
                    let cur = crate::gemini::VOICES.iter().find(|(id, _)| *id == self.s.gemini_voice).map_or(self.s.gemini_voice.clone(), |(_, l)| l.to_string());
                    egui::ComboBox::from_id_salt("gm_voice").selected_text(cur).width(fw).show_ui(ui, |ui| {
                        for (id, label) in crate::gemini::VOICES {
                            ui.selectable_value(&mut self.s.gemini_voice, id.to_string(), *label);
                        }
                    });
                });
                row(ui, "Volume", |ui| {
                    ui.add(egui::Slider::new(&mut self.s.volume, 0.0..=1.5).show_value(false));
                });
                row(ui, "Pitch", |ui| pitch_slider(ui, &mut self.s.voice_pitch));
                row(ui, "Speaking speed", |ui| speed_slider(ui, &mut self.s.speech_speed));
                if ui.button("Test voice").on_hover_text("Replays its last reply with these settings").clicked() {
                    self.save_settings();
                    let _ = self.tx.send(CoreMsg::TestVoice);
                }
                row(ui, "I speak", |ui| {
                    let label = |l: &str| if l == "he-en" { "Hebrew and English" } else { "English" };
                    egui::ComboBox::from_id_salt("gm_langs").selected_text(label(&self.s.languages)).width(fw).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.s.languages, "en".to_string(), "English");
                        ui.selectable_value(&mut self.s.languages, "he-en".to_string(), "Hebrew and English");
                    });
                });
                row(ui, "Wait after I stop", |ui| {
                    ui.add(egui::Slider::new(&mut self.s.silence_secs, 0.4..=3.0).suffix(" s").fixed_decimals(1));
                });
                ui.checkbox(&mut self.s.headphones, "I use headphones (so I can talk over it)");
                hint_text(ui, pal, "With speakers, the mic is muted while it talks, so it doesn't hear itself.");
            } else {
                hint_text(ui, pal, "Uses your Claude subscription. Press the talk hotkey, speak, and it answers.");
            }

            section(ui, pal, "You two");
            row(ui, "Its name", |ui| {
                bidi::text_edit(ui, &mut self.s.name, font(14.0), false, "name", |t| t.desired_width(fw));
            });
            self.picture_row(ui);
            row(ui, "Your name", |ui| {
                bidi::text_edit(ui, &mut self.s.user_name, font(14.0), false, "uname", |t| t.desired_width(fw).hint_text("What should it call you?"));
            });
            row(ui, "Personality", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (n, _) in PERSONALITIES.iter().map(|(n, d)| (*n, *d)).chain([("Custom", "")]) {
                        if ui.selectable_label(self.s.personality == n, n).clicked() {
                            self.s.personality = n.into();
                        }
                    }
                });
            });
            let desc = if self.s.personality == "Custom" { String::new() } else { self.s.personality_text() };
            if !desc.is_empty() {
                hint_text(ui, pal, &desc);
            } else {
                bidi::text_edit(ui, &mut self.s.custom_personality, font(13.5), true, "pers", |t| {
                    t.desired_width(f32::INFINITY).desired_rows(3).hint_text("Describe how it should be: e.g. \"a sarcastic gamer friend who loves Souls games\"")
                });
            }

            ui.label(RichText::new("About you").font(font(13.5)).color(pal.text));
            bidi::text_edit(ui, &mut self.s.about_you, font(13.5), true, "about", |t| {
                t.desired_width(f32::INFINITY).desired_rows(2).hint_text("Anything it should know: what you like, what helps you focus, what to avoid. Stays on this PC, in its instructions.")
            });

            if !self.s.gemini() {
            section(ui, pal, "Talking");
            row(ui, "I speak", |ui| {
                let label = |l: &str| if l == "he-en" { "Hebrew and English" } else { "English" };
                egui::ComboBox::from_id_salt("langs").selected_text(label(&self.s.languages)).width(fw).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.s.languages, "en".to_string(), "English");
                    ui.selectable_value(&mut self.s.languages, "he-en".to_string(), "Hebrew and English");
                });
            });
            if self.s.hebrew() {
                hint_text(ui, pal, "Understanding Hebrew uses your graphics card for a moment each time you talk (about 0.3 s). The first download is about 1.4 GB.");
            }
            row(ui, "Stop listening after", |ui| {
                ui.add(egui::Slider::new(&mut self.s.silence_secs, 0.6..=4.0).suffix(" s of quiet").fixed_decimals(1));
            });

            section(ui, pal, "Its voice");
            ui.checkbox(&mut self.s.speak_replies, "Read replies out loud");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.s.natural_voice, true, "Natural (Azure)");
                ui.selectable_value(&mut self.s.natural_voice, false, "Offline");
            });
            if self.s.natural_voice {
                hint_text(ui, pal, "Microsoft's natural voices (the ones Edge and Copilot use), in Hebrew and English. Needs a free Azure Speech key: 500,000 characters a month are free. Replies are sent to Azure to be spoken.");
                row(ui, "English voice", |ui| {
                    let cur = crate::azure::EN_VOICES.iter().find(|(id, _)| *id == self.s.azure_voice_en).map_or(self.s.azure_voice_en.clone(), |(_, l)| l.to_string());
                    egui::ComboBox::from_id_salt("az_en").selected_text(cur).width(fw).show_ui(ui, |ui| {
                        for (id, label) in crate::azure::EN_VOICES {
                            ui.selectable_value(&mut self.s.azure_voice_en, id.to_string(), *label);
                        }
                    });
                });
                if self.s.hebrew() {
                    row(ui, "Hebrew voice", |ui| {
                        let cur = crate::azure::HE_VOICES.iter().find(|(id, _)| *id == self.s.azure_voice_he).map_or(self.s.azure_voice_he.clone(), |(_, l)| l.to_string());
                        egui::ComboBox::from_id_salt("az_he").selected_text(cur).width(fw).show_ui(ui, |ui| {
                            for (id, label) in crate::azure::HE_VOICES {
                                ui.selectable_value(&mut self.s.azure_voice_he, id.to_string(), *label);
                            }
                        });
                    });
                }
                row(ui, "Azure region", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.s.azure_region).desired_width(fw).hint_text("e.g. westeurope"));
                });
                row(ui, "Speech key", |ui| {
                    let hint = if self.azure_has_key { "Saved (type to replace)" } else { "Paste your key here" };
                    let r = ui.add(egui::TextEdit::singleline(&mut self.azure_key_input).password(true).desired_width(fw - 64.0).hint_text(hint));
                    let enter = (r.lost_focus() || r.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
                    let clicked = ui.add_enabled(!self.azure_key_input.trim().is_empty(), egui::Button::new("Save")).clicked();
                    if (clicked || enter) && !self.azure_key_input.trim().is_empty() {
                        match crate::azure::save_key(&self.azure_key_input) {
                            Ok(()) => {
                                self.azure_has_key = true;
                                self.azure_key_input.clear();
                                self.azure_msg.clear();
                                self.save_settings();
                            }
                            Err(e) => self.azure_msg = format!("Couldn't save the key: {e}"),
                        }
                    }
                });
                if !self.azure_msg.is_empty() {
                    ui.label(RichText::new(&self.azure_msg).font(font(12.0)).color(pal.danger));
                }
                if !self.azure_has_key || self.s.azure_region.trim().is_empty() {
                    hint_text(ui, pal, "Until the key and region are set, the offline voice is used (English only).");
                }
            } else {
                row(ui, "Offline voice", |ui| {
                    let cur = VOICES.iter().find(|(id, _)| *id == self.s.voice).map_or(self.s.voice.clone(), |(_, l)| l.to_string());
                    egui::ComboBox::from_id_salt("voice").selected_text(cur).width(fw).show_ui(ui, |ui| {
                        for (id, label) in VOICES {
                            ui.selectable_value(&mut self.s.voice, id.to_string(), *label);
                        }
                    });
                });
                hint_text(ui, pal, "Runs on your PC and nothing leaves it, but it's English only and sounds more robotic.");
            }
            row(ui, "Volume", |ui| {
                ui.add(egui::Slider::new(&mut self.s.volume, 0.0..=1.5).show_value(false));
            });
            row(ui, "Pitch", |ui| pitch_slider(ui, &mut self.s.voice_pitch));
            row(ui, "Speaking speed", |ui| speed_slider(ui, &mut self.s.speech_speed));
            if ui.button("Test voice").on_hover_text("Plays a short sample with these settings").clicked() {
                self.save_settings();
                let _ = self.tx.send(CoreMsg::TestVoice);
            }
            let voice_ready = self.shared.lock().unwrap().voice_ready;
            if !voice_ready {
                hint_text(ui, pal, "Some voice files aren't downloaded yet. Press \"Set up voice\" on the chat page.");
            }

            }

            section(ui, pal, "Hotkeys (work everywhere, even in games)");
            row(ui, if self.s.gemini() { "Mute / unmute" } else { "Talk" }, |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.s.talk_hotkey).desired_width(fw));
            });
            row(ui, "Show / hide", |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.s.show_hotkey).desired_width(fw));
            });
            for hk in [&self.s.talk_hotkey, &self.s.show_hotkey] {
                if !hk.trim().is_empty() && crate::hotkeys::parse(hk).is_none() {
                    ui.label(RichText::new(format!("\"{hk}\" isn't a hotkey I understand. Try something like Ctrl+Alt+Space or Ctrl+Shift+F9.")).font(font(12.0)).color(pal.danger));
                }
            }
            if self.s.gemini() {
                hint_text(ui, pal, "Mutes or unmutes your mic. Pressed while it's talking, it stops it instead.");
            } else {
                hint_text(ui, pal, "Press Talk once, speak, and it sends when you stop. Press it while it's talking to interrupt.");
            }

            section(ui, pal, "Talking on its own");
            row(ui, "Starts talking", |ui| {
                let label = |m: u8| match m {
                    0 => "Only when I talk",
                    1 => "Now and then",
                    _ => "A lot",
                };
                egui::ComboBox::from_id_salt("reach_out").selected_text(label(self.s.reach_out)).width(fw).show_ui(ui, |ui| {
                    for m in [0u8, 1, 2] {
                        ui.selectable_value(&mut self.s.reach_out, m, label(m));
                    }
                });
            });
            if !self.s.gemini() {
                ui.add_enabled(self.s.reach_out > 0, egui::Checkbox::new(&mut self.s.speak_checkins, "Say these out loud"));
            }
            hint_text(ui, pal, "Like a friend in the room, it sometimes speaks up first: adds a thought after you go quiet, asks how something you mentioned went, reacts when you open a game, or suggests a break after hours on one thing. It never pops up or takes focus, stays quiet when you're away from the PC, and in a voice call it stays quiet while you're muted.");

            section(ui, pal, "What it can see");
            ui.checkbox(&mut self.s.share_app, "Tell it which app or game is in front");
            if self.s.gemini() {
                hint_text(ui, pal, "It sees your screen only when you ask (\"look at this\") or while the eye button is on. Otherwise it just knows the name of the app or window in front, if the box above is ticked.");
            } else {
                hint_text(ui, pal, "It only sees your screen when you ask: say \"look at this\", or press the eye button before sending.");
            }

            if !self.s.gemini() {
                section(ui, pal, "Brain");
                row(ui, "Model", |ui| {
                    let cur = MODELS.iter().find(|(id, _)| *id == self.s.model).map_or(self.s.model.clone(), |(_, l)| l.to_string());
                    egui::ComboBox::from_id_salt("model").selected_text(cur).width(fw).show_ui(ui, |ui| {
                        for (id, label) in MODELS {
                            ui.selectable_value(&mut self.s.model, id.to_string(), *label);
                        }
                    });
                });
                match crate::brain::find_claude(&self.s) {
                    Some(p) => hint_text(ui, pal, &format!("Uses your Claude subscription through Claude Code ({}).", p.display())),
                    None => {
                        ui.label(RichText::new("Claude Code wasn't found. Install it and sign in once by running `claude` in a terminal, or set its path below.").font(font(12.0)).color(pal.danger));
                    }
                }
                row(ui, "Claude Code path", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.s.claude_path).desired_width(fw).hint_text("Found automatically"));
                });
            }

            section(ui, pal, "Window");
            ui.checkbox(&mut self.s.always_on_top, "Keep on top of other windows");

            section(ui, pal, "What it remembers about you");
            hint_text(ui, pal, "It adds things here as it gets to know you, and every so often goes over your recent chats to update it. You can change or delete anything.");
            // the memory keeper may have updated it meanwhile; never over their own edits
            if self.memory_saved && self.memory_checked.elapsed() > Duration::from_secs(2) {
                self.memory_checked = Instant::now();
                self.memory = config::load_memory();
            }
            ui.ctx().request_repaint_after(Duration::from_secs(2));
            let r = bidi::text_edit(ui, &mut self.memory, font(13.5), true, "memory", |t| t.desired_width(f32::INFINITY).desired_rows(5));
            if r.changed() {
                self.memory_saved = false;
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.memory_saved, egui::Button::new("Save memory")).clicked() {
                    config::save_memory(&self.memory);
                    self.memory_saved = true;
                    // the brain reads memory when it starts; restart it to pick up edits
                    let _ = self.tx.send(CoreMsg::RestartBrain);
                }
                let armed = self.confirm_clear.is_some_and(|t| t.elapsed() < Duration::from_secs(4));
                let label = if armed { "Click again to clear the chat" } else { "Clear chat" };
                if ui.button(RichText::new(label).color(if armed { pal.danger } else { pal.text })).clicked() {
                    if armed {
                        let _ = self.tx.send(CoreMsg::ClearChat);
                        self.confirm_clear = None;
                    } else {
                        self.confirm_clear = Some(Instant::now());
                    }
                }
            });
            ui.add_space(4.0);
            hint_text(ui, pal, &format!("Your chat, settings and memory are stored in {}", config::data_dir().display()));
        });
    }

    fn close_settings(&mut self) {
        if !self.memory_saved {
            config::save_memory(&self.memory);
            self.memory_saved = true;
            let _ = self.tx.send(CoreMsg::RestartBrain);
        }
        self.save_settings();
        self.page = Page::Chat;
    }
}

impl App {
    fn gemini_key_row(&mut self, ui: &mut egui::Ui) {
        row(ui, "Gemini API key", |ui| {
            let hint = if self.gemini_has_key { "Saved (type to replace)" } else { "Paste your key here" };
            let w = (ui.available_width() - 70.0).clamp(100.0, 256.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.gemini_key_input).password(true).desired_width(w).hint_text(hint));
            let enter = (r.lost_focus() || r.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
            let clicked = ui.add_enabled(!self.gemini_key_input.trim().is_empty(), egui::Button::new("Save")).clicked();
            if (clicked || enter) && !self.gemini_key_input.trim().is_empty() {
                match crate::gemini::save_key(&self.gemini_key_input) {
                    Ok(()) => {
                        self.gemini_has_key = true;
                        self.gemini_key_input.clear();
                        self.gemini_msg.clear();
                        self.s.engine = "gemini".into();
                        self.save_settings();
                        // connect with the new key
                        let _ = self.tx.send(CoreMsg::Reconnect);
                    }
                    Err(e) => self.gemini_msg = format!("Couldn't save the key: {e}"),
                }
            }
        });
    }
}

fn section(ui: &mut egui::Ui, pal: Pal, title: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(title).font(bold(14.5)).color(pal.accent));
}

fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::new(120.0, 24.0), Sense::hover());
        ui.painter().text(pos2(r.min.x, r.center().y), egui::Align2::LEFT_CENTER, label, font(13.5), ui.visuals().text_color());
        add(ui);
    });
}

fn hint_text(ui: &mut egui::Ui, pal: Pal, t: &str) {
    ui.add(egui::Label::new(RichText::new(t).font(font(12.0)).color(pal.dim)).wrap());
}

// ------------------------------------------------------------------ face / talk mode

impl App {
    /// Buddy's face: the profile picture, or its initial on a colored circle.
    fn face(&mut self, p: &egui::Painter, center: egui::Pos2, r: f32) {
        let want = self.s.avatar.trim().to_string();
        let key = format!("{want}|{:?}", self.s.avatar_crop);
        if self.avatar_tex.as_ref().map(|(f, _)| f.as_str()) != Some(key.as_str()) && (self.avatar_tex.is_some() || !want.is_empty()) {
            self.avatar_tex = if want.is_empty() {
                None
            } else {
                crate::avatar::texture(p.ctx(), &want, self.s.avatar_crop).map(|t| (key.clone(), t))
            };
            if self.avatar_tex.is_none() && !want.is_empty() {
                // the file is gone or unreadable: remember that, don't retry every frame
                self.avatar_tex = None;
                self.s.avatar.clear();
                self.save_settings();
            }
        }
        if let Some((_, tex)) = &self.avatar_tex {
            crate::avatar::paint_circle(p, center, r, tex);
        } else {
            crate::theme::gradient_circle(p, center, r, crate::theme::ICON_TOP, crate::theme::ICON_BOTTOM);
            let initial = self.s.name.trim().chars().next().unwrap_or('B').to_uppercase().to_string();
            p.text(center, egui::Align2::CENTER_CENTER, initial, bold(r), Color32::WHITE);
        }
    }

    /// The chat hidden: a big face that glows while it talks (and softly while you do).
    fn talk_view(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let (status, partial, user_partial, mic, hint) = {
            let sh = self.shared.lock().unwrap();
            let hint = sh.hint.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(6)).map(|(h, _)| h.clone());
            (sh.status, sh.partial.clone(), sh.user_partial.clone(), f32::from_bits(sh.level.load(Ordering::Relaxed)), hint)
        };
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let p = ui.painter_at(rect);
        let t = ui.input(|i| i.time) as f32;
        let r = (rect.width().min(rect.height()) * 0.24).clamp(40.0, 130.0);
        let center = pos2(rect.center().x, rect.min.y + rect.height() * 0.40);

        let mut out = crate::voice::out_level();
        if status == Status::Speaking && self.shared.lock().unwrap().demo {
            out = 0.6 + 0.3 * (t * 3.0).sin(); // no real voice in demo mode
        }
        let (glow, color) = match status {
            Status::Speaking => (0.35 + 0.65 * out.max((t * 6.0).sin().abs() * 0.15), pal.accent),
            Status::Listening => (mic, pal.listen),
            Status::Thinking | Status::Transcribing | Status::Connecting => (0.12 + 0.12 * (t * 2.4).sin().abs(), pal.accent),
            _ => (0.0, pal.accent),
        };
        if glow > 0.01 {
            // a soft halo: stacked translucent rings, faintest outside
            let spread = r * (0.15 + 0.45 * glow);
            let steps = 16;
            for i in (1..=steps).rev() {
                let f = i as f32 / steps as f32;
                let a = 0.10 * glow * (1.0 - f).powf(0.7) + 0.02 * glow;
                p.circle_filled(center, r + spread * f, color.gamma_multiply(a));
            }
            if status == Status::Speaking {
                p.circle_stroke(center, r + 3.0, Stroke::new(3.0, color.gamma_multiply(0.5 + 0.5 * glow)));
            }
            if status == Status::Listening && mic > crate::voice::TALKING {
                // they're talking: a bright ring around the face that pulses with their voice
                p.circle_stroke(center, r + 4.0 + spread * 0.25, Stroke::new(3.0 + 3.0 * mic, color.gamma_multiply(0.6 + 0.4 * mic)));
            }
        }
        self.face(&p, center, r);

        // name, what's going on, and the words as they're said
        let mut y = center.y + r + r * 0.2 + 18.0;
        let name = if self.s.name.trim().is_empty() { "Companion" } else { self.s.name.trim() };
        p.text(pos2(center.x, y), egui::Align2::CENTER_TOP, name, bold(20.0), pal.text);
        y += 28.0;
        let line = match status {
            Status::Speaking => "Talking",
            Status::Listening if mic > crate::voice::TALKING => "Hearing you",
            Status::Listening if self.s.gemini() => "Listening",
            Status::Listening => "Listening\u{2026}",
            Status::Muted => "Mic muted",
            Status::Connecting => "Connecting\u{2026}",
            Status::Thinking | Status::Transcribing => "Thinking\u{2026}",
            Status::Idle => "",
        };
        let call = self.call_mode();
        if status == Status::Muted {
            // a red mic-off badge on the face, like a muted call
            let b = center + vec2(r * 0.72, r * 0.72);
            let br = (r * 0.22).clamp(12.0, 24.0);
            p.circle_filled(b, br + 3.0, pal.bg);
            p.circle_filled(b, br, pal.danger);
            p.text(b, egui::Align2::CENTER_CENTER, icon::MIC_OFF, font(br), Color32::WHITE);
        }
        if call {
            // no text in a call, except why it isn't connected
            let problem = {
                let sh = self.shared.lock().unwrap();
                if sh.live_stopped { sh.msgs.iter().rev().find(|m| m.role == Role::Note).map(|m| m.text.clone()) } else { None }
            };
            if let Some(t) = problem {
                let w = (rect.width() - 40.0).min(420.0);
                let g = bidi::galley(&p, &t, font(13.0), pal.danger, w, 4);
                p.galley(pos2(center.x - g.size().x / 2.0, y), g, pal.danger);
            }
            return;
        }
        if !line.is_empty() {
            p.text(pos2(center.x, y), egui::Align2::CENTER_TOP, line, font(13.0), pal.dim);
            y += 24.0;
        }
        let caption = match status {
            _ if !partial.trim().is_empty() => Some((partial, pal.text)),
            _ if !user_partial.trim().is_empty() => Some((user_partial, pal.dim)),
            _ => hint.map(|h| (h, pal.dim)),
        };
        if let Some((text, c)) = caption {
            // only the end of a long reply: the newest words are what matters
            let chars: Vec<char> = text.trim().chars().collect();
            let tail: String = chars[chars.len().saturating_sub(160)..].iter().collect();
            let w = (rect.width() - 40.0).min(460.0);
            let g = bidi::galley(&p, &tail, font(14.0), c, w, 3);
            let x = center.x - g.size().x / 2.0;
            p.galley(pos2(x, y), g, c);
        }
    }

    fn picture_row(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        if self.picking {
            let picked = self.avatar_pick.lock().unwrap().take();
            if let Some(choice) = picked {
                self.picking = false;
                if let Some(path) = choice {
                    match crate::avatar::import(&path) {
                        Ok(name) => {
                            self.s.avatar = name;
                            self.s.avatar_crop = Default::default();
                            self.avatar_msg.clear();
                            self.open_crop(ui.ctx());
                        }
                        Err(e) => self.avatar_msg = e,
                    }
                }
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            }
        }
        row(ui, "Picture", |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            let p = ui.painter().clone();
            self.face(&p, r.center(), 13.0);
            ui.add_space(4.0);
            let label = if self.picking { "Choosing\u{2026}" } else if self.s.avatar.is_empty() { "Choose a picture\u{2026}" } else { "Change" };
            if ui.add_enabled(!self.picking, egui::Button::new(label)).clicked() {
                self.picking = true;
                let slot = self.avatar_pick.clone();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let r = crate::avatar::pick_file();
                    *slot.lock().unwrap() = Some(r);
                    ctx.request_repaint();
                });
            }
            if !self.s.avatar.is_empty() && !self.picking && ui.button("Crop").clicked() {
                self.open_crop(ui.ctx());
            }
            if !self.s.avatar.is_empty() && !self.picking && ui.button("Remove").clicked() {
                self.s.avatar_crop = Default::default();
                self.s.avatar.clear();
                crate::avatar::remove_old("");
            }
        });
        if !self.avatar_msg.is_empty() {
            hint_text(ui, pal, &self.avatar_msg);
        }
    }
}

// ------------------------------------------------------------------ crop editor

impl App {
    fn open_crop(&mut self, ctx: &egui::Context) {
        let path = crate::avatar::stored_path(&self.s.avatar);
        match crate::avatar::load_full(&path) {
            Some(img) => {
                self.crop_tex = Some(ctx.load_texture("avatar-crop", img, egui::TextureOptions::LINEAR));
                self.crop = self.s.avatar_crop;
                self.page = Page::Crop;
            }
            None => self.avatar_msg = "Couldn't open the picture to crop it.".into(),
        }
    }

    fn crop_page(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let Some(tex) = self.crop_tex.clone() else {
            self.page = Page::Settings;
            return;
        };
        let mut done = None;
        ui.horizontal(|ui| {
            if icon_button(ui, icon::BACK, false, pal).on_hover_text("Cancel").clicked() {
                done = Some(false);
            }
            ui.label(RichText::new("Crop the picture").font(bold(18.0)).color(pal.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let save = egui::Button::new(RichText::new("Save").color(pal.on_accent)).fill(pal.accent).corner_radius(CornerRadius::same(8));
                if ui.add(save).clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
        });
        hint_text(ui, pal, "Drag the circle to move it. Scroll or use the slider to zoom.");
        ui.add_space(6.0);

        let [w, h] = tex.resolution();
        let (w, h) = (w as f32, h as f32);
        let avail = ui.available_size() - vec2(0.0, 40.0);
        let k = (avail.x / w).min(avail.y.max(60.0) / h);
        let (area, resp) = ui.allocate_exact_size(vec2(avail.x, h * k), Sense::click_and_drag());
        let img = egui::Rect::from_center_size(area.center(), vec2(w * k, h * k));
        let p = ui.painter_at(area);
        let full = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        p.image(tex.id(), img, full, Color32::WHITE);
        // dim everything, then draw the chosen circle again at full brightness
        p.rect_filled(img, CornerRadius::ZERO, Color32::from_black_alpha(150));
        let mut c = self.crop.clamp(w, h);
        if resp.dragged() {
            let d = resp.drag_delta();
            c.cx += d.x / k / w;
            c.cy += d.y / k / h;
        }
        if resp.hovered() {
            // wheel notches, read straight from the events (zoom in = scroll up)
            let lines: f32 = ui.input(|i| {
                i.events
                    .iter()
                    .map(|e| match e {
                        egui::Event::MouseWheel { unit, delta, .. } => match unit {
                            egui::MouseWheelUnit::Line => delta.y,
                            egui::MouseWheelUnit::Point => delta.y / 50.0,
                            egui::MouseWheelUnit::Page => delta.y * 5.0,
                        },
                        _ => 0.0,
                    })
                    .sum()
            });
            if lines != 0.0 {
                c.side *= 0.9f32.powf(lines);
            }
        }
        c = c.clamp(w, h);
        let side_px = c.side * w.min(h);
        let center = pos2(img.min.x + c.cx * w * k, img.min.y + c.cy * h * k);
        let uv = egui::Rect::from_center_size(pos2(c.cx, c.cy), vec2(side_px / w, side_px / h));
        crate::avatar::paint_circle_uv(&p, center, side_px * k / 2.0, tex.id(), uv);
        p.circle_stroke(center, side_px * k / 2.0, Stroke::new(2.0, Color32::WHITE));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Zoom").font(font(13.5)).color(pal.text));
            // zoom = how much of the short edge the circle covers, shown as 1x..10x
            let mut zoom = 1.0 / c.side;
            if ui.add(egui::Slider::new(&mut zoom, 1.0..=10.0).logarithmic(true).show_value(false)).changed() {
                c.side = 1.0 / zoom;
                c = c.clamp(w, h);
            }
            ui.add_space(8.0);
            if ui.button("Reset").clicked() {
                c = Default::default();
            }
        });
        if c != self.crop {
            // the slider changes it after the picture was drawn: draw again
            ui.ctx().request_repaint();
        }
        self.crop = c;
        match done {
            Some(true) => {
                self.s.avatar_crop = self.crop;
                self.save_settings();
                self.crop_tex = None;
                self.page = Page::Settings;
            }
            Some(false) => {
                self.crop_tex = None;
                self.page = Page::Settings;
            }
            None => {}
        }
    }
}

// ------------------------------------------------------------------ call mode

impl App {
    /// Talk mode with Gemini Live: a voice call with no text on screen.
    fn call_mode(&self) -> bool {
        self.s.talk_view && self.s.gemini() && self.page == Page::Chat
    }

    /// Just the call buttons: share screen and mute (plus the key box if it isn't connected yet).
    fn call_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let (status, level, sharing, live_stopped) = {
            let sh = self.shared.lock().unwrap();
            (sh.status, f32::from_bits(sh.level.load(Ordering::Relaxed)), sh.sharing, sh.live_stopped)
        };
        if live_stopped && !self.gemini_has_key {
            // can't have a call without a key: fall back to the normal bar with its key box
            self.input_bar(ui);
            return;
        }
        ui.add_space(4.0);
        let size = 52.0;
        let gap = 22.0;
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), size + 8.0), Sense::hover());
        let c = row.center();
        let eye_c = c - vec2((size + gap) / 2.0, 0.0);
        let mic_c = c + vec2((size + gap) / 2.0, 0.0);

        // share screen
        let eye_rect = egui::Rect::from_center_size(eye_c, vec2(size, size));
        let eye = ui.interact(eye_rect, ui.make_persistent_id("call-eye"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if sharing {
            "It can see your screen. Click to stop."
        } else {
            "Let it see your screen"
        });
        let p = ui.painter();
        let eye_fill = if sharing { pal.accent } else if eye.hovered() { pal.line } else { pal.bubble };
        p.circle_filled(eye_c, size / 2.0, eye_fill);
        p.text(eye_c, egui::Align2::CENTER_CENTER, icon::EYE, font(20.0), if sharing { Color32::WHITE } else { pal.text });
        if eye.clicked() {
            let _ = self.tx.send(CoreMsg::ToggleShare);
        }

        // mute / unmute (or reconnect)
        let mic_rect = egui::Rect::from_center_size(mic_c, vec2(size, size));
        let muted = status == Status::Muted;
        let tip = match status {
            Status::Muted => "Unmute",
            Status::Connecting => "Connecting",
            Status::Idle => "Connect",
            _ => "Mute",
        };
        let mic = ui.interact(mic_rect, ui.make_persistent_id("call-mic"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
        let p = ui.painter();
        let talking = status == Status::Listening && level > crate::voice::TALKING;
        if status == Status::Listening {
            mic_halo(p, mic_c, size / 2.0, level, pal.listen);
        }
        let fill = match status {
            Status::Muted => pal.danger,
            Status::Connecting | Status::Idle => pal.dim,
            // lights up while they talk, like a call app's speaking indicator
            _ if talking => pal.listen,
            _ if mic.hovered() => pal.line,
            _ => pal.bubble,
        };
        p.circle_filled(mic_c, size / 2.0, fill);
        let glyph_color = if talking || muted || matches!(status, Status::Connecting | Status::Idle) { Color32::WHITE } else { pal.text };
        p.text(mic_c, egui::Align2::CENTER_CENTER, if muted { icon::MIC_OFF } else { icon::MIC }, font(20.0), glyph_color);
        if mic.clicked() {
            let _ = self.tx.send(CoreMsg::Talk);
        }
        ui.add_space(6.0);
    }
}

/// `length` is a length scale (smaller is faster); shown the intuitive way round.
fn speed_slider(ui: &mut egui::Ui, length: &mut f32) {
    let mut speed = 2.0 - *length;
    let word = if speed > 1.1 { "fast" } else if speed < 0.9 { "slow" } else { "normal" };
    if ui.add(egui::Slider::new(&mut speed, 0.6..=1.4).show_value(false).text(word)).changed() {
        *length = 2.0 - speed;
    }
}

/// Semitones up or down, for every voice; it keeps the speaking speed.
fn pitch_slider(ui: &mut egui::Ui, st: &mut f32) {
    let word = if st.abs() < 0.25 { "normal".to_string() } else if *st > 0.0 { format!("higher (+{st:.1})") } else { format!("deeper ({st:.1})") };
    ui.add(egui::Slider::new(st, -4.0..=4.0).step_by(0.5).show_value(false).text(word))
        .on_hover_text("Changes how high or deep it sounds, without changing how fast it talks");
}

/// Offscreen screenshots of the demo UI, for checking the look without opening a window:
/// `cargo test --release ui_shots -- --ignored` writes `%TEMP%\companion-ui-*.png`.
#[cfg(test)]
mod shots {
    use crate::backend::App as _;
    use crate::raster::{self, Target, Textures};

    fn shot(name: &str, theme: egui::Theme, status: &str, talk_view: bool) {
        shot_with(name, theme, status, |app| app.s.talk_view = talk_view, 640);
    }

    fn shot_with(name: &str, theme: egui::Theme, status: &str, setup: impl Fn(&mut super::App), h: usize) {
        unsafe {
            std::env::set_var("COMPANION_DATA", std::env::temp_dir().join("companion-rs-shots"));
            std::env::set_var("COMPANION_DEMO_STATUS", status);
        }
        let ctx = egui::Context::default();
        let mut app = super::App::new(&ctx, true);
        ctx.set_theme(theme);
        setup(&mut app);
        let w = 900usize;
        let mut tex = Textures::default();
        let mut px = vec![0u32; w * h];
        for _ in 0..6 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                ..Default::default()
            };
            let full = ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            for (id, ds) in &full.textures_delta.set {
                for d in ds {
                    tex.set(*id, d);
                }
            }
            let prims = ctx.tessellate(full.shapes, full.pixels_per_point);
            let mut t = Target { buf: &mut px, w, h };
            raster::clear(&mut t, 0);
            raster::paint(&mut t, &tex, &prims, full.pixels_per_point);
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        let mut img = image::RgbImage::new(w as u32, h as u32);
        for (i, p) in px.iter().enumerate() {
            img.put_pixel((i % w) as u32, (i / w) as u32, image::Rgb([(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
        }
        img.save(std::env::temp_dir().join(format!("companion-ui-{name}.png"))).unwrap();
    }

    #[test]
    #[ignore]
    fn ui_shots() {
        shot("dark-chat", egui::Theme::Dark, "listening", false);
        shot("dark-talk", egui::Theme::Dark, "listening", true);
        shot("light-chat", egui::Theme::Light, "speaking", false);
        shot("light-talk", egui::Theme::Light, "speaking", true);
        let settings = |engine: &'static str| {
            move |app: &mut super::App| {
                app.s.engine = engine.into();
                app.page = super::Page::Settings;
            }
        };
        shot_with("settings-gemini", egui::Theme::Dark, "listening", settings("gemini"), 1500);
        shot_with("settings-claude", egui::Theme::Light, "", settings("claude"), 1900);
    }
}
