//! Questions in the middle of the window.

use super::kit::{self, Do, Field, Icon, Item, Look, Menu};
use super::theme::{self, *};
use super::{App, ai_bar};
use crate::ai;
use crate::edit::Edit;
use crate::layout::PaneId;
use crate::ssh::{Ask, AskKind};
use crate::store::{AiConfig, AiKind, Auth, Book, Host, Id as HostId, Spot, parse_address};
use egui::{Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

pub struct Dialog {
    pub id: u64,
    kind: Kind,
}

enum Kind {
    Confirm(Confirm),
    Secret(Secret),
    Host(Box<HostForm>),
    Vault(VaultForm),
    Ai(AiForm),
}

struct Confirm {
    title: String,
    text: String,
    /// Shown in the terminal's font, such as what would be pasted.
    code: Option<String>,
    buttons: Vec<(String, Look, Option<Do>)>,
    cancel: String,
    /// Goes away with this terminal.
    pane: Option<PaneId>,
}

struct Secret {
    pane: PaneId,
    host: HostId,
    title: String,
    text: String,
    note: Option<String>,
    fields: Vec<(String, bool, String)>,
    remember: Option<bool>,
    reply: Option<oneshot::Sender<Vec<Zeroizing<String>>>>,
}

pub struct HostForm {
    old: Host,
    address: String,
    port: String,
    user: String,
    color: usize,
    auth: Auth,
    secret: String,
    key_path: String,
    name: String,
    tag: String,
    folder: String,
    alive_on: bool,
    alive: String,
    reconnect: bool,
    tmux: bool,
    error: Option<(&'static str, String)>,
}

struct VaultForm {
    create: bool,
    why: String,
    password: String,
    again: String,
    error: Option<String>,
}

struct AiForm {
    on: bool,
    kind: AiKind,
    key: String,
    url: String,
    model: String,
    error: Option<String>,
    busy: bool,
}

type Buttons<'a> = Vec<(&'a str, Look, Do)>;

impl Dialog {
    fn new(kind: Kind) -> Dialog {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Dialog { id: NEXT.fetch_add(1, Relaxed), kind }
    }
    pub fn is_vault(&self) -> bool {
        matches!(self.kind, Kind::Vault(_))
    }

    pub fn confirm(title: &str, text: &str, buttons: Buttons) -> Dialog {
        let buttons = buttons.into_iter().map(|(n, l, f)| (n.to_owned(), l, Some(f))).collect();
        Dialog::new(Kind::Confirm(Confirm { title: title.into(), text: text.into(), code: None, buttons, cancel: "Cancel".into(), pane: None }))
    }
    pub fn notice(title: &str, text: &str) -> Dialog {
        let mut d = Dialog::confirm(title, text, vec![]);
        if let Kind::Confirm(c) = &mut d.kind {
            c.cancel = "OK".into();
        }
        d
    }

    pub fn paste(text: String, into: String, pane: PaneId) -> Dialog {
        let lines: Vec<&str> = text.lines().collect();
        let mut code = lines.iter().take(6).map(|l| if l.chars().count() > 300 { l.chars().take(300).collect::<String>() + " … (longer)" } else { (*l).to_owned() }).collect::<Vec<_>>().join("\n");
        if lines.len() > 6 {
            code += &format!("\nand {} more", lines.len() - 6);
        }
        let title = format!("Paste {} lines into {into}?", lines.len());
        let mut d = Dialog::confirm(&title, "Each line may run as soon as it is pasted.", vec![("Paste", Look::Main, Box::new(move |a: &mut App| a.paste_now(pane, &text)))]);
        if let Kind::Confirm(c) = &mut d.kind {
            (c.code, c.pane) = (Some(code), Some(pane));
        }
        d
    }

    pub fn edit_clash(e: Arc<Edit>) -> Dialog {
        let (a, b) = (e.clone(), e.clone());
        Dialog::confirm(
            &format!("{} changed on the server", e.name()),
            "Someone or something else changed this file after you opened it. Uploading replaces their version with yours. Otherwise your version stays open in your editor, and nothing is uploaded until you save again.",
            vec![
                ("Upload mine", Look::Danger, Box::new(move |_: &mut App| a.choose(true))),
                ("Keep the server's version", Look::Plain, Box::new(move |_: &mut App| b.choose(false))),
            ],
        )
    }

    pub fn ask(a: Ask, book: &Book) -> Dialog {
        let (host, pane, reply) = (a.host, a.pane, a.reply);
        let saved = book.host(host.id).is_some();
        let trust = |reply: oneshot::Sender<_>, title: String, text: String, code: String, button: &str, look: Look| {
            let mut d = Dialog::confirm(&title, &text, vec![(button, look, Box::new(move |_: &mut App| drop(reply.send(vec![]))) as Do)]);
            if let Kind::Confirm(c) = &mut d.kind {
                (c.code, c.pane) = (Some(code), Some(pane));
            }
            d
        };
        let (title, text, note, fields, remember) = match a.kind {
            AskKind::NewKey { kind, print } => {
                return trust(
                    reply,
                    format!("First time connecting to {}", host.name),
                    format!("{} identifies itself with this key. If you were given its fingerprint, check that they match. You are only asked once.", host.address),
                    format!("{kind}\n{print}"),
                    "Trust and connect",
                    Look::Main,
                );
            }
            AskKind::ChangedKey { kind, old, new } => {
                return trust(
                    reply,
                    format!("The identity of {} has changed", host.name),
                    "This happens when a server is reinstalled. It also happens when someone is pretending to be your server to steal your password. Unless you know why it changed, cancel and ask whoever runs the server.".into(),
                    format!("Before\n{old}\nNow, {kind}\n{new}"),
                    "Trust the new identity",
                    Look::Danger,
                );
            }
            AskKind::Password { note } => (
                format!("Password for {}", host.login()),
                String::new(),
                note,
                vec![("Password".to_owned(), false, String::new())],
                (saved && host.auth == Auth::Password).then_some(true),
            ),
            AskKind::Passphrase { path, note } => (
                "Passphrase for your key".into(),
                format!("The key file {path} is protected."),
                note,
                vec![("Passphrase".to_owned(), false, String::new())],
                saved.then_some(true),
            ),
            AskKind::Questions { title, text, prompts } => {
                let title = if title.trim().is_empty() { format!("{} asks", host.name) } else { format!("{}: {}", host.name, title.trim()) };
                let fields = prompts.into_iter().map(|(p, echo)| (p.trim_end_matches([':', ' ']).to_owned(), echo, String::new()));
                (title, text.trim().to_owned(), None, fields.collect(), None)
            }
        };
        Dialog::new(Kind::Secret(Secret { pane, host: host.id, title, text, note, fields, remember, reply: Some(reply) }))
    }

    pub fn host(h: Host, book: &Book) -> Dialog {
        let folder = h.folder.and_then(|f| book.folder(f)).map(|f| f.name.clone()).unwrap_or_default();
        Dialog::new(Kind::Host(Box::new(HostForm {
            address: h.address.clone(),
            port: h.port.to_string(),
            user: h.user.clone(),
            color: h.color,
            auth: h.auth,
            secret: String::new(),
            key_path: h.key_path.clone(),
            name: h.name.clone(),
            tag: h.tag.clone(),
            folder,
            alive_on: h.keepalive > 0,
            alive: if h.keepalive > 0 { h.keepalive } else { 30 }.to_string(),
            reconnect: h.reconnect,
            tmux: h.tmux,
            error: None,
            old: h,
        })))
    }

    pub fn vault(create: bool, why: &str) -> Dialog {
        Dialog::new(Kind::Vault(VaultForm { create, why: why.into(), password: String::new(), again: String::new(), error: None }))
    }

    pub fn ai(c: &AiConfig) -> Dialog {
        Dialog::new(Kind::Ai(AiForm { on: c.on, kind: c.kind, key: String::new(), url: c.url.clone(), model: c.model.clone(), error: None, busy: false }))
    }
}

enum End {
    Stay,
    Close,
    Cancel,
}

/// A place inside the dialog that moves down as things are added.
struct Page {
    left: f32,
    y: f32,
    width: f32,
}
impl Page {
    fn title(&mut self, ui: &Ui, t: &str) {
        let g = ui.painter().layout(t.to_owned(), bold(19.0), TEXT, self.width);
        let h = g.size().y;
        ui.painter().galley(pos2(self.left, self.y), g, TEXT);
        self.y += h + 10.0;
    }
    fn text(&mut self, ui: &Ui, t: &str, c: egui::Color32) {
        if !t.is_empty() {
            self.y += kit::paragraph(ui.painter(), pos2(self.left, self.y), self.width, t, c) + 12.0;
        }
    }
    /// A labelled place for a field: `n` of three columns, from column `at`.
    fn spot(&self, ui: &Ui, at: usize, n: usize, name: &str) -> Rect {
        const GAP: f32 = 12.0;
        let col = (self.width - 2.0 * GAP) / 3.0;
        let x = self.left + at as f32 * (col + GAP);
        let w = n as f32 * col + (n - 1) as f32 * GAP;
        kit::label(ui.painter(), x, self.y + 8.0, w, name, theme::ui(13.5), MUTED);
        Rect::from_min_size(pos2(x, self.y + 19.0), vec2(w, 34.0))
    }
    fn next(&mut self) {
        self.y += 64.0;
    }
    /// A row of buttons. Returns the one pressed.
    fn buttons(&mut self, ui: &mut Ui, id: Id, names: &[(&str, Look)]) -> Option<usize> {
        let (mut x, mut hit) = (self.left, None);
        for (i, (n, look)) in names.iter().enumerate() {
            let w = kit::button_width(ui, n).max(84.0);
            if x + w > self.left + self.width + 1.0 && i > 0 {
                x = self.left;
                self.y += 42.0;
            }
            let look = if *look == Look::Plain { Look::Plain } else { *look };
            if kit::button(ui, Rect::from_min_size(pos2(x, self.y), vec2(w, 36.0)), id.with(("button", i)), n, look).clicked() {
                hit = Some(i);
            }
            x += w + 9.0;
        }
        self.y += 36.0;
        hit
    }
}

fn segments<T: Copy + PartialEq>(ui: &mut Ui, r: Rect, id: Id, now: &mut T, all: &[(T, &str)]) {
    ui.painter().rect(r, 5.0, DEEP, Stroke::new(1.0, LINE), StrokeKind::Inside);
    let w = (r.width() - 4.0) / all.len() as f32;
    for (i, (v, name)) in all.iter().enumerate() {
        let b = Rect::from_min_size(pos2(r.left() + 2.0 + i as f32 * w, r.top() + 2.0), vec2(w, r.height() - 4.0));
        let resp = ui.interact(b, id.with(i), Sense::click());
        let on = *now == *v;
        if on || resp.hovered() {
            ui.painter().rect_filled(b, 4.0, if on { RAISED } else { kit::HOVER });
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(b, 4.0, Stroke::new(1.5, LAMP), StrokeKind::Inside);
        }
        let g = kit::elided(ui.painter(), name, if on { bold(14.5) } else { theme::ui(14.5) }, if on { TEXT } else { MUTED }, w - 8.0);
        ui.painter().galley(b.center() - g.size() / 2.0, g, TEXT);
        if resp.clicked() {
            *now = *v;
        }
    }
}

impl App {
    /// Lists that should have the keyboard again after a question.
    fn keeps_keys(&self, id: Id) -> bool {
        id == super::hosts::keys_id() || self.lists().any(|l| l.key() == id)
    }

    pub fn show_dialog(&mut self, ctx: &egui::Context) {
        self.dialogs.retain(|d| match &d.kind {
            Kind::Confirm(c) => c.pane.is_none_or(|p| self.panes.contains_key(&p)),
            Kind::Secret(s) => !s.reply.as_ref().is_some_and(|r| r.is_closed()),
            _ => true,
        });
        let Some(mut d) = self.dialogs.pop_front() else {
            if self.dialog_shown != 0 {
                self.dialog_shown = 0;
                match self.before_dialog.take() {
                    Some(id) => self.give_keys(id),
                    None => self.focus_terminal(),
                }
            }
            return;
        };
        let fresh = self.dialog_shown != d.id;
        if self.dialog_shown == 0 && self.before_dialog.is_none() {
            self.before_dialog = ctx.memory(|m| m.focused()).filter(|f| self.keeps_keys(*f));
        }
        let id = Id::unique(("dialog", d.id));
        let width: f32 = match &d.kind {
            Kind::Confirm(_) => 480.0,
            Kind::Secret(_) | Kind::Vault(_) => 420.0,
            Kind::Host(_) => 560.0,
            Kind::Ai(_) => 540.0,
        };
        let screen = ctx.content_rect();
        let end = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(Pos2::ZERO).constrain(false).fade_in(false).show(ctx, |ui| {
            // Nothing in it can take the keyboard until the window has been laid out as the top layer.
            let ready = ui.is_enabled() && ui.memory(|m| m.top_modal_layer()) == Some(ui.layer_id());
            ctx.memory_mut(|m| m.set_modal_layer(ui.layer_id()));
            if fresh && ready {
                self.dialog_shown = d.id;
            } else if fresh {
                ctx.request_repaint();
            }
            ui.painter().rect_filled(screen, 0.0, egui::Color32::from_rgba_unmultiplied(6, 13, 16, 165));
            ui.interact(screen, id.with("behind"), Sense::CLICK | Sense::DRAG);
            // The height is known from the last time it was drawn.
            let (tall, mut scroll) = ui.data(|m| m.get_temp::<(f32, f32)>(id)).unwrap_or((0.0, 0.0));
            let h = tall.min(screen.height() - 16.0);
            let w = width.min(screen.width() - 16.0);
            let card = Rect::from_center_size(screen.center(), vec2(w, h)).translate(vec2(0.0, -(screen.height() - h) * 0.08));
            let card = Rect::from_min_size(card.min.round(), card.size());
            ui.painter().rect_filled(card.translate(vec2(0.0, 6.0)).expand(6.0), 14.0, egui::Color32::from_black_alpha(60));
            ui.painter().rect(card, 10.0, PANEL, Stroke::new(1.0, LINE), StrokeKind::Inside);
            let mut inside = ui.new_child(UiBuilder::new().max_rect(card).id_salt("inside"));
            inside.set_clip_rect(card);
            if tall > h {
                scroll -= ui.input(|i| i.smooth_scroll_delta.y);
            }
            scroll = scroll.clamp(0.0, (tall - h).max(0.0));
            let mut page = Page { left: card.left() + 24.0, y: card.top() + 22.0 - scroll, width: w - 48.0 };
            let end = self.dialog_body(&mut inside, id, &mut d, &mut page, fresh);
            let now = page.y + 22.0 + scroll - card.top();
            if let Some(o) = kit::thumb(&mut inside, card, id.with("scroll"), scroll, now) {
                scroll = o;
            }
            if (now - tall).abs() > 0.5 {
                ctx.request_discard("the dialog's height changed");
            }
            ui.data_mut(|m| m.insert_temp(id, (now, scroll)));
            end
        });
        let esc = self.menu.is_none() && ctx.input(|i| i.key_pressed(Key::Escape));
        match end.inner {
            End::Stay if !esc => self.dialogs.push_front(d),
            End::Close => {}
            _ => {
                if matches!(d.kind, Kind::Vault(_)) {
                    self.vault_done();
                }
            }
        }
    }

    fn dialog_body(&mut self, ui: &mut Ui, id: Id, d: &mut Dialog, page: &mut Page, fresh: bool) -> End {
        let first = |ui: &Ui, f: Id| {
            if fresh {
                ui.memory_mut(|m| m.request_focus(f));
            }
        };
        let enter = ui.input(|i| i.key_pressed(Key::Enter)) && !fresh && self.menu.is_none();
        // With no field or button in use, Enter means the main button.
        let default = enter && ui.memory(|m| m.focused().is_none());
        // Moves to another field, which must not see the same Enter again.
        let move_to = |ui: &Ui, f: Id| {
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            ui.memory_mut(|m| m.request_focus(f));
        };
        match &mut d.kind {
            Kind::Confirm(c) => {
                page.title(ui, &c.title);
                page.text(ui, &c.text, MUTED);
                if let Some(code) = &c.code {
                    let g = ui.painter().layout(code.clone(), mono(13.0), TEXT, page.width - 24.0);
                    let r = Rect::from_min_size(pos2(page.left, page.y), vec2(page.width, g.size().y + 18.0));
                    ui.painter().rect_filled(r, 5.0, DEEP);
                    ui.painter().galley(r.min + vec2(12.0, 9.0), g, TEXT);
                    page.y = r.bottom() + 16.0;
                }
                page.y += 4.0;
                let mut names: Vec<(&str, Look)> = c.buttons.iter().map(|(n, l, _)| (&n[..], *l)).collect();
                names.push((&c.cancel, Look::Plain));
                // Cancel has the keyboard, so Enter can't delete anything by accident.
                first(ui, id.with(("button", names.len() - 1)));
                match page.buttons(ui, id, &names) {
                    Some(i) if i < c.buttons.len() => {
                        self.acts.extend(c.buttons[i].2.take());
                        End::Close
                    }
                    Some(_) => End::Cancel,
                    None => End::Stay,
                }
            }
            Kind::Secret(s) => {
                page.title(ui, &s.title);
                page.text(ui, &s.text, MUTED);
                page.text(ui, s.note.as_deref().unwrap_or(""), CORAL);
                first(ui, id.with(0));
                let n = s.fields.len();
                let mut done = default;
                for (i, (name, echo, text)) in s.fields.iter_mut().enumerate() {
                    let r = page.spot(ui, 0, 3, name);
                    let f = kit::field(ui, r, id.with(i), text, Field { password: !*echo, ..Default::default() });
                    page.next();
                    if f.lost_focus() && enter {
                        if i + 1 == n {
                            done = true;
                        } else {
                            move_to(ui, id.with(i + 1));
                        }
                    }
                }
                if let Some(r) = &mut s.remember {
                    kit::checkbox(ui, pos2(page.left, page.y), id.with("remember"), r, "Remember it, encrypted on this PC");
                    page.y += 36.0;
                }
                match page.buttons(ui, id, &[("Continue", Look::Main), ("Cancel", Look::Plain)]) {
                    Some(1) => return End::Cancel,
                    Some(_) => done = true,
                    None => {}
                }
                if !done {
                    return End::Stay;
                }
                let answers: Vec<Zeroizing<String>> = s.fields.drain(..).map(|f| Zeroizing::new(f.2)).collect();
                match s.remember {
                    Some(true) => _ = self.remember.insert(s.pane, (s.host, answers[0].clone())),
                    _ => _ = self.remember.remove(&s.pane),
                }
                let _ = s.reply.take().unwrap().send(answers);
                End::Close
            }
            Kind::Vault(v) => {
                page.title(ui, if v.create { "Choose a master password" } else { "Unlock your saved passwords" });
                let why = if v.create {
                    format!("{} You type this one password when you start the app. It can't be recovered if you forget it.", v.why)
                } else {
                    v.why.clone()
                };
                page.text(ui, &why, MUTED);
                first(ui, id.with(0));
                let r = page.spot(ui, 0, 3, "Master password");
                let mut done = kit::field(ui, r, id.with(0), &mut v.password, Field { password: true, ..Default::default() }).lost_focus() && enter;
                page.next();
                if v.create {
                    if done {
                        move_to(ui, id.with(1));
                    }
                    let r = page.spot(ui, 0, 3, "Type it again");
                    done = kit::field(ui, r, id.with(1), &mut v.again, Field { password: true, ..Default::default() }).lost_focus() && enter;
                    page.next();
                }
                done |= default;
                page.text(ui, v.error.as_deref().unwrap_or(""), CORAL);
                let names = if v.create { ["Save", "Don't save passwords"] } else { ["Unlock", "Not now"] };
                match page.buttons(ui, id, &[(names[0], Look::Main), (names[1], Look::Plain)]) {
                    Some(1) => return End::Cancel,
                    Some(_) => done = true,
                    None => {}
                }
                if !done {
                    return End::Stay;
                }
                if v.create && v.password != v.again {
                    v.error = Some("The two are not the same.".into());
                    ui.memory_mut(|m| m.request_focus(id.with(1)));
                    kit::select_text(ui.ctx(), id.with(1), v.again.chars().count());
                    return End::Stay;
                }
                let r = if v.create { self.vault.create(&v.password) } else { self.vault.unlock(&v.password) };
                if let Err(e) = r {
                    v.error = Some(format!("{e:#}"));
                    ui.memory_mut(|m| m.request_focus(id.with(0)));
                    kit::select_text(ui.ctx(), id.with(0), v.password.chars().count());
                    return End::Stay;
                }
                zeroize::Zeroize::zeroize(&mut v.password);
                zeroize::Zeroize::zeroize(&mut v.again);
                self.vault_done();
                End::Close
            }
            Kind::Host(f) => self.host_form(ui, id, f, page, fresh, enter),
            Kind::Ai(f) => self.ai_form(ui, id, d.id, f, page, fresh, enter),
        }
    }

    fn host_form(&mut self, ui: &mut Ui, id: Id, f: &mut HostForm, page: &mut Page, fresh: bool, enter: bool) -> End {
        let new = f.old.id == 0;
        page.title(ui, &if new { "New host".to_owned() } else { format!("Edit {}", f.old.name) });
        let bad = |n: &str| f.error.as_ref().is_some_and(|e| e.0 == n);
        let wrong = ["address", "port", "user", "name", "folder", "alive", "key"].map(bad);
        let field = |ui: &mut Ui, r: Rect, name: &str, text: &mut String, hint: &str, bad: bool| kit::field(ui, r, id.with(name), text, Field { hint, bad, ..Default::default() });
        if fresh {
            ui.memory_mut(|m| m.request_focus(id.with("address")));
        }
        let mut go = enter && ui.memory(|m| m.focused().is_none());

        let r = page.spot(ui, 0, 2, "Address");
        let a = field(ui, r, "address", &mut f.address, "203.0.113.10 or deploy@example.com", wrong[0]);
        go |= a.lost_focus() && enter;
        if a.lost_focus() {
            f.split_address();
        }
        let r = page.spot(ui, 2, 1, "Port");
        go |= field(ui, r, "port", &mut f.port, "22", wrong[1]).lost_focus() && enter;
        page.next();

        let r = page.spot(ui, 0, 2, "User");
        go |= field(ui, r, "user", &mut f.user, "root", wrong[2]).lost_focus() && enter;
        let r = page.spot(ui, 2, 1, "Colour");
        for (i, c) in HOST.iter().enumerate() {
            let at = pos2(r.left() + 11.0 + i as f32 * 26.0, r.center().y);
            let b = ui.interact(Rect::from_center_size(at, vec2(25.0, 30.0)), id.with(("color", i)), Sense::click());
            ui.painter().circle_filled(at, 9.0, *c);
            if f.color == i || b.has_focus() || b.hovered() {
                ui.painter().circle_stroke(at, 11.5, Stroke::new(1.5, if f.color == i { TEXT } else { MUTED }));
            }
            if b.clicked() {
                f.color = i;
            }
        }
        page.next();

        let r = page.spot(ui, 0, 3, "Log in with");
        segments(ui, r, id.with("auth"), &mut f.auth, &[(Auth::Password, "Password"), (Auth::Key, "Key file"), (Auth::Ask, "Ask every time")]);
        page.next();
        let kept = f.old.has_secret && f.old.auth == f.auth;
        match f.auth {
            Auth::Password => {
                let r = page.spot(ui, 0, 3, "Password");
                let hint = if kept { "Saved. Type to replace it" } else { "Optional. Kept encrypted on this PC" };
                go |= kit::field(ui, r, id.with("secret"), &mut f.secret, Field { hint, password: true, ..Default::default() }).lost_focus() && enter;
                page.next();
            }
            Auth::Key => {
                let r = page.spot(ui, 0, 2, "Key file");
                let w = kit::button_width(ui, "Browse");
                let (path, b) = r.split_left_right_at_x(r.right() - w - 6.0);
                go |= field(ui, path, "key", &mut f.key_path, r"C:\Users\you\.ssh\id_ed25519", wrong[6]).lost_focus() && enter;
                if kit::button(ui, b.with_min_x(b.left() + 6.0), id.with("browse"), "Browse", Look::Plain).clicked() {
                    let start = std::env::var("USERPROFILE").unwrap_or_default() + r"\.ssh";
                    self.picker(
                        move || rfd::FileDialog::new().set_title("Choose your private key").set_directory(start).pick_file(),
                        |a, p| {
                            if let Some(Dialog { kind: Kind::Host(f), .. }) = a.dialogs.front_mut() {
                                f.key_path = p.to_string_lossy().into_owned();
                            }
                        },
                    );
                }
                let r = page.spot(ui, 2, 1, "Passphrase");
                let hint = if kept { "Saved" } else { "If it has one" };
                go |= kit::field(ui, r, id.with("secret"), &mut f.secret, Field { hint, password: true, ..Default::default() }).lost_focus() && enter;
                page.next();
            }
            Auth::Ask => page.text(ui, "Nothing is stored. You type the password each time you connect.", MUTED),
        }

        let r = page.spot(ui, 0, 2, "Name");
        go |= field(ui, r, "name", &mut f.name, "Same as address", wrong[3]).lost_focus() && enter;
        let r = page.spot(ui, 2, 1, "Tag");
        go |= field(ui, r, "tag", &mut f.tag, "web", false).lost_focus() && enter;
        page.next();

        let r = page.spot(ui, 0, 3, "Folder");
        go |= field(ui, r, "folder", &mut f.folder, "No folder", wrong[4]).lost_focus() && enter;
        let arrow = Rect::from_center_size(pos2(r.right() - 17.0, r.center().y), vec2(28.0, 28.0));
        if !self.book.folders.is_empty() && kit::icon_button(ui, arrow, id.with("folders"), Icon::Open, "Choose a folder", MUTED, true) {
            let pick = |name: String, shown: String| {
                Item::new(shown, move |a| {
                    if let Some(Dialog { kind: Kind::Host(f), .. }) = a.dialogs.front_mut() {
                        f.folder = name;
                    }
                })
            };
            let mut items: Vec<Item> = self.book.folders.iter().map(|g| pick(g.name.clone(), g.name.clone())).collect();
            items.push(pick(String::new(), "No folder".into()).line());
            let mut m = Menu::new(r.left_bottom() + vec2(0.0, 3.0), items);
            m.min_width = r.width();
            self.menu = Some(m);
        }
        page.next();

        ui.painter().hline(page.left..=page.left + page.width, page.y + 2.0, Stroke::new(1.0, LINE));
        page.y += 12.0;
        let end = kit::checkbox(ui, pos2(page.left, page.y), id.with("alive on"), &mut f.alive_on, "Send a keepalive every");
        let r = Rect::from_min_size(pos2(end + 8.0, page.y - 1.0), vec2(54.0, 26.0));
        go |= kit::field(ui, r, id.with("alive"), &mut f.alive, Field { small: true, bad: wrong[5], ..Default::default() }).lost_focus() && enter;
        kit::label(ui.painter(), r.right() + 8.0, r.center().y, 80.0, "seconds", theme::ui(14.5), TEXT);
        page.y += 29.0;
        kit::checkbox(ui, pos2(page.left, page.y), id.with("reconnect"), &mut f.reconnect, "Reconnect automatically if the connection drops");
        page.y += 29.0;
        kit::checkbox(ui, pos2(page.left, page.y), id.with("tmux"), &mut f.tmux, "Keep programs running while disconnected (needs tmux on the server)");
        page.y += 38.0;

        if let Some((_, e)) = &f.error {
            page.text(ui, &e.clone(), CORAL);
        }
        let connect = match page.buttons(ui, id, &[("Save and connect", Look::Main), ("Save", Look::Plain), ("Cancel", Look::Plain)]) {
            Some(0) => true,
            Some(1) => false,
            Some(_) => return End::Cancel,
            None if go => true,
            None => return End::Stay,
        };
        match self.save_host(f) {
            Ok(host) => {
                if connect {
                    self.open(Spot::Host(host));
                }
                End::Close
            }
            Err(e) => {
                ui.memory_mut(|m| m.request_focus(id.with(e.0)));
                let n = [("address", &f.address), ("port", &f.port), ("user", &f.user), ("name", &f.name), ("folder", &f.folder), ("alive", &f.alive), ("key", &f.key_path)]
                    .iter()
                    .find(|x| x.0 == e.0)
                    .map_or(0, |x| x.1.chars().count());
                kit::select_text(ui.ctx(), id.with(e.0), n);
                f.error = Some(e);
                End::Stay
            }
        }
    }

    fn save_host(&mut self, f: &mut HostForm) -> Result<HostId, (&'static str, String)> {
        f.split_address();
        let err = |field: &'static str, text: &str| Err((field, text.to_owned()));
        if !parse_address(&f.address).is_some_and(|a| a.0.is_none()) {
            return err("address", "Enter the server address, for example 203.0.113.10.");
        }
        let user = f.user.trim().to_owned();
        if user.is_empty() || user.contains(char::is_whitespace) {
            return err("user", "Enter the user name you log in with.");
        }
        let Some(port) = f.port.trim().parse::<u16>().ok().filter(|p| *p > 0) else {
            return err("port", "Port must be a number from 1 to 65535. SSH normally uses 22.");
        };
        if f.auth == Auth::Key && f.key_path.trim().is_empty() {
            return err("key", "Choose the key file to log in with.");
        }
        let keepalive = match f.alive.trim().parse::<u32>() {
            _ if !f.alive_on => 0,
            Ok(n) if (1..=3600).contains(&n) => n,
            _ => return err("alive", "Keepalive seconds must be a number from 1 to 3600."),
        };
        let name = if f.name.trim().is_empty() { f.address.trim() } else { f.name.trim() };
        if self.book.hosts.iter().any(|o| o.id != f.old.id && o.name.eq_ignore_ascii_case(name)) {
            return Err(("name", format!("You already have a host called {name}. Pick another name.")));
        }
        let folder = self.book.folder_named(&f.folder).map_err(|e| ("folder", e))?;
        let h = Host {
            id: f.old.id,
            name: name.to_owned(),
            address: f.address.trim().to_owned(),
            port,
            user,
            auth: f.auth,
            key_path: f.key_path.trim().trim_matches('"').to_owned(),
            color: f.color,
            tag: f.tag.trim().to_owned(),
            folder,
            keepalive,
            reconnect: f.reconnect,
            tmux: f.tmux,
            has_secret: f.old.has_secret,
        };
        // A saved password must not be sent to a different server or as a different user.
        let same = h.auth == f.old.auth && h.address == f.old.address && h.port == f.old.port && h.user == f.old.user && h.key_path == f.old.key_path;
        let quick = f.old.id == 0;
        let id = self.book.put_host(h).map_err(|e| ("name", e))?;
        if !f.secret.is_empty() && f.auth != Auth::Ask {
            self.keep_secret(id, Zeroizing::new(std::mem::take(&mut f.secret)));
        } else if !same {
            self.forget_secret(id);
        }
        if quick {
            // Terminals opened by quick connect become this saved host.
            let h = self.book.host(id).unwrap().clone();
            for p in self.panes.values_mut() {
                if matches!(&p.spot, Spot::Quick(q) if q.login() == h.login()) {
                    p.spot = Spot::Host(id);
                }
            }
            self.save_session();
        }
        self.dirty = true;
        Ok(id)
    }

    /// The saved key belongs to the address it was entered for, and never goes to another one.
    fn keeps_ai_key(&self, f: &AiForm) -> bool {
        let ai = &self.book.settings.ai;
        f.on && ai.kind == f.kind && ai.url == f.url.trim()
    }

    #[allow(clippy::too_many_arguments)]
    fn ai_form(&mut self, ui: &mut Ui, id: Id, dialog: u64, f: &mut AiForm, page: &mut Page, fresh: bool, enter: bool) -> End {
        page.title(ui, "Connect an AI");
        let was = f.kind;
        let r = Rect::from_min_size(pos2(page.left, page.y), vec2(page.width, 36.0));
        segments(ui, r, id.with("kind"), &mut f.kind, &[(AiKind::Claude, "Claude"), (AiKind::OpenAi, "OpenAI or compatible"), (AiKind::Local, "Model on this PC")]);
        page.y += 48.0;
        if was != f.kind || (fresh && f.url.is_empty()) {
            f.url = match f.kind {
                AiKind::Claude => String::new(),
                AiKind::OpenAi => ai::OPENAI_URL.into(),
                AiKind::Local => ai::OLLAMA_URL.into(),
            };
            f.error = None;
            if was != f.kind {
                f.model.clear();
                f.key.clear();
            }
        }
        page.text(
            ui,
            match f.kind {
                AiKind::Claude => "By Anthropic. Needs an API key from your Anthropic account.",
                AiKind::OpenAi => "OpenAI, or any service that works the same way. Most need an API key.",
                AiKind::Local => "Runs through Ollama. No key, and nothing leaves your PC. Needs a fairly powerful PC.",
            },
            MUTED,
        );
        let mut go = enter && ui.memory(|m| m.focused().is_none());
        if f.kind != AiKind::Local {
            let r = page.spot(ui, 0, 3, "API key");
            let kept = self.keeps_ai_key(f);
            let hint = if kept { "Saved. Type to replace it" } else { "Kept encrypted on this PC" };
            go |= kit::field(ui, r, id.with("key"), &mut f.key, Field { hint, password: true, ..Default::default() }).lost_focus() && enter;
            page.next();
        }
        if f.kind != AiKind::Claude {
            let r = page.spot(ui, 0, 3, "Address");
            go |= kit::field(ui, r, id.with("url"), &mut f.url, Field::default()).lost_focus() && enter;
            page.next();
        }
        let r = page.spot(ui, 0, 3, "Model");
        let hint = match f.kind {
            AiKind::Claude => ai::CLAUDE_MODEL,
            AiKind::OpenAi => "The model's name, from your provider",
            AiKind::Local => "The name shown by: ollama list",
        };
        go |= kit::field(ui, r, id.with("model"), &mut f.model, Field { hint, ..Default::default() }).lost_focus() && enter;
        page.next();
        page.text(
            ui,
            "It is sent your question, the server's system and the current folder. Text from the terminal is sent only if you select it first. Passwords and keys are never sent, and it never runs anything by itself.",
            MUTED,
        );
        page.text(ui, f.error.as_deref().unwrap_or(""), CORAL);
        let main = if f.busy { "Testing" } else { "Test and connect" };
        let mut names = vec![(main, Look::Main), ("Cancel", Look::Plain)];
        if f.on {
            names.push(("Disconnect", Look::Quiet));
        }
        match page.buttons(ui, id, &names) {
            Some(1) => return End::Cancel,
            Some(2) => {
                self.ai_disconnect();
                return End::Close;
            }
            Some(_) => go = true,
            None => {}
        }
        if !go || f.busy {
            return End::Stay;
        }
        let url = f.url.trim().to_owned();
        if f.kind != AiKind::Claude && !(url.starts_with("http://") || url.starts_with("https://")) {
            f.error = Some("Enter an address that starts with http:// or https://".into());
            return End::Stay;
        }
        if f.kind != AiKind::Claude && f.model.trim().is_empty() {
            f.error = Some("Enter the name of the model to use.".into());
            return End::Stay;
        }
        let cfg = AiConfig { on: true, kind: f.kind, url, model: f.model.trim().to_owned() };
        let typed = f.key.trim().to_owned();
        let kept = self.keeps_ai_key(f);
        let key = if typed.is_empty() { if kept { self.ai_key() } else { None } } else { Some(Zeroizing::new(typed)) };
        if f.kind == AiKind::Claude && key.is_none() {
            f.error = Some("Enter your API key.".into());
            return End::Stay;
        }
        (f.busy, f.error) = (true, None);
        let (c, k) = (cfg.clone(), key.clone());
        let q = ai_bar::test_question();
        self.background(async move { ai::suggest(&c, k, &q).await }, move |a, r| {
            let Some(i) = a.dialogs.iter().position(|d| d.id == dialog) else { return };
            match r {
                Ok(_) => {
                    a.dialogs.remove(i);
                    a.ai_connected(cfg, key);
                }
                Err(e) => {
                    if let Kind::Ai(f) = &mut a.dialogs[i].kind {
                        (f.busy, f.error) = (false, Some(e));
                    }
                }
            }
        });
        End::Stay
    }
}

impl HostForm {
    /// Moves a typed `user@host:port` into the fields it belongs in.
    fn split_address(&mut self) {
        if let Some((user, host, port)) = parse_address(&self.address) {
            self.address = host;
            if let Some(u) = user {
                self.user = u;
            }
            if let Some(p) = port {
                self.port = p.to_string();
            }
        }
    }
}
