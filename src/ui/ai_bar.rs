//! The strip under the terminals that suggests a command. It never runs one.

use super::kit::{self, Field, Look};
use super::theme::{self, *};
use super::{App, dialogs::Dialog};
use crate::ai::{self, Question, Suggestion};
use crate::store::{AiConfig, AiKind};
use egui::{Id, Key, Rect, Ui, pos2, vec2};
use zeroize::Zeroizing;

#[derive(Default)]
pub struct AiBar {
    pub open: bool,
    ask: String,
    busy: bool,
    turn: u64,
    got: Option<Result<Suggestion, String>>,
    /// Kept while the app runs, so a locked vault doesn't get in the way twice.
    key: Option<Zeroizing<String>>,
    /// A question waiting for the vault to be unlocked.
    waiting: bool,
    /// The key still has to be put in the vault.
    unsaved: bool,
}

fn ask_id() -> Id {
    Id::unique("ask ai")
}

pub fn test_question() -> Question {
    Question { ask: "Show the current folder".into(), system: "Linux".into(), folder: "/".into(), selected: None }
}

impl App {
    pub fn toggle_ai(&mut self) {
        if !self.book.settings.ai.on {
            return self.dialogs.push_back(Dialog::ai(&self.book.settings.ai));
        }
        self.ai.open = !self.ai.open;
        if self.ai.open {
            self.give_keys(ask_id());
        } else {
            self.focus_terminal();
        }
    }
    pub fn ai_connected(&mut self, cfg: AiConfig, key: Option<Zeroizing<String>>) {
        self.say(format!("{} is connected", ai::name(&cfg)));
        self.book.settings.ai = cfg;
        self.dirty = true;
        self.ai = AiBar { open: true, unsaved: key.is_some(), key, ..Default::default() };
        self.give_keys(ask_id());
        self.keep_ai_key();
    }
    pub fn ai_disconnect(&mut self) {
        self.book.settings.ai = AiConfig::default();
        self.dirty = true;
        self.ai = AiBar::default();
        let _ = self.vault.remove(ai::SECRET);
        self.say("AI disconnected and its key removed");
    }
    fn keep_ai_key(&mut self) {
        let Some(k) = self.ai.key.clone().filter(|_| self.ai.unsaved) else { return };
        if !self.vault.unlocked() {
            return self.need_vault("The API key is kept encrypted on this PC.");
        }
        self.ai.unsaved = false;
        if let Err(e) = self.vault.set(ai::SECRET, &k) {
            self.say(format!("The API key could not be saved: {e:#}"));
        }
    }
    pub fn ai_key(&self) -> Option<Zeroizing<String>> {
        self.ai.key.clone().or_else(|| self.vault.get(ai::SECRET))
    }
    pub fn ai_vault_done(&mut self, open: bool) {
        if open {
            self.keep_ai_key();
        }
        self.ai.unsaved = false;
        if std::mem::take(&mut self.ai.waiting) {
            if open {
                self.ask_ai();
            } else {
                self.ai.got = Some(Err("The API key is locked. Ask again to unlock it.".into()));
            }
        }
    }

    fn ask_ai(&mut self) {
        let ask = self.ai.ask.trim().to_owned();
        if ask.is_empty() || self.ai.busy {
            return;
        }
        let cfg = self.book.settings.ai.clone();
        let key = self.ai_key();
        if key.is_none() && cfg.kind == AiKind::Claude && self.vault.exists() && !self.vault.unlocked() {
            self.ai.waiting = true;
            return self.need_vault("Your API key is locked.");
        }
        let pane = self.live().and_then(|p| self.panes.get(&p));
        let system = match pane.and_then(|p| p.link()) {
            Some(l) => l.system(),
            None => "Windows, PowerShell".into(),
        };
        let q = Question {
            ask,
            system,
            folder: pane.and_then(|p| p.cwd.clone()).unwrap_or_default(),
            selected: pane.and_then(|p| p.term.lock().selected()),
        };
        self.ai.turn += 1;
        (self.ai.busy, self.ai.got) = (true, None);
        let turn = self.ai.turn;
        self.background(async move { ai::suggest(&cfg, key, &q).await }, move |a, r| {
            if a.ai.turn == turn {
                (a.ai.busy, a.ai.got) = (false, Some(r));
            }
        });
    }

    pub fn ai_height(&self, ui: &Ui, width: f32) -> f32 {
        if !self.ai.open {
            return 0.0;
        }
        match &self.ai.got {
            None if self.ai.busy => 94.0,
            None => 52.0,
            Some(r) => 52.0 + self.answer_height(ui, width - 24.0, r),
        }
    }
    fn answer_height(&self, ui: &Ui, w: f32, r: &Result<Suggestion, String>) -> f32 {
        match r {
            Err(e) => kit::paragraph_height(ui.painter(), w, e) + 16.0,
            Ok(s) => {
                let code = if s.command.is_empty() { 0.0 } else { command(ui, w, s).size().y.max(32.0) + 8.0 };
                code + kit::paragraph_height(ui.painter(), w, &note(s)) + 14.0
            }
        }
    }

    pub fn ai_bar(&mut self, ui: &mut Ui, r: Rect) {
        ui.painter().rect_filled(r, 0.0, RAISED);
        let y = r.top() + 26.0;
        let name = ai::name(&self.book.settings.ai).to_owned();
        let left = r.left() + 12.0;
        let end = kit::label(ui.painter(), left, y, 120.0, &name, bold(15.0), TEXT);
        let mut x = r.right() - 12.0;
        let mut button = |ui: &mut Ui, n: &str| {
            let w = kit::button_width(ui, n);
            x -= w;
            let b = Rect::from_min_size(pos2(x, y - 17.0), vec2(w, 34.0));
            x -= 9.0;
            kit::button(ui, b, Id::unique(("ai", n)), n, Look::Dark).clicked()
        };
        let settings = button(ui, "Settings");
        let mut go = button(ui, "Ask");
        let field = Rect::from_min_max(pos2(end + 11.0, y - 17.0), pos2(x, y + 17.0));
        let f = kit::field(ui, field, ask_id(), &mut self.ai.ask, Field { hint: "What do you want to do?", ..Default::default() });
        if f.lost_focus() {
            go |= ui.input(|i| i.key_pressed(Key::Enter));
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.ai.open = false;
                return self.focus_terminal();
            }
        }
        if settings {
            self.dialogs.push_back(Dialog::ai(&self.book.settings.ai));
        }
        if go {
            self.ask_ai();
            // Enter goes on to "Put at prompt" once there is an answer.
            ui.memory_mut(|m| m.request_focus(ask_id()));
            kit::select_text(ui.ctx(), ask_id(), self.ai.ask.chars().count());
        }

        let w = r.width() - 24.0;
        let mut at = pos2(left, r.top() + 54.0);
        match &self.ai.got {
            None if self.ai.busy => {
                kit::label(ui.painter(), at.x, at.y + 14.0, w, "Thinking", theme::ui(14.5), MUTED);
            }
            None => {}
            Some(Err(e)) => {
                kit::paragraph(ui.painter(), at, w, e, CORAL);
            }
            Some(Ok(s)) => {
                let s = s.clone();
                if !s.command.is_empty() {
                    let g = command(ui, w, &s);
                    let h = g.size().y.max(32.0);
                    let b = Rect::from_min_size(pos2(at.x + g.size().x + 12.0, at.y + h / 2.0 - 16.0), vec2(kit::button_width(ui, "Put at prompt"), 32.0));
                    ui.painter().galley(pos2(at.x, at.y + (h - g.size().y) / 2.0), g, LAMP);
                    if kit::button(ui, b, Id::unique("put"), "Put at prompt", Look::Dark).clicked()
                        && let Some(p) = self.live()
                    {
                        self.put_at_prompt(p, s.command.clone());
                        self.say("Check the command, then press Enter to run it");
                    }
                    at.y += h + 8.0;
                }
                let c = if ai::danger(&s.command).is_some() { LAMP } else { MUTED };
                kit::paragraph(ui.painter(), at, w, &note(&s), c);
            }
        }
    }
}

fn command(ui: &Ui, w: f32, s: &Suggestion) -> std::sync::Arc<egui::Galley> {
    let room = w - kit::button_width(ui, "Put at prompt") - 14.0;
    ui.painter().layout(s.command.clone(), mono(14.0), LAMP, room)
}
fn note(s: &Suggestion) -> String {
    match ai::danger(&s.command) {
        Some(d) => format!("{d} {}", s.note),
        None => s.note.clone(),
    }
}
