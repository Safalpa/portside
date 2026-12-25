//! The left panel: saved hosts in folders, search and quick connect.

use super::kit::{self, Field, Icon, Item, Look, Menu};
use super::theme::{self, *};
use super::{App, Drag, Drop, dialogs::Dialog};
use crate::layout::Side;
use crate::store::{Host, Id as HostId, Spot, parse_address};
use egui::{Id, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

const ROW: f32 = 31.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Host(HostId),
    Folder(HostId),
}

#[derive(Default)]
pub struct Panel {
    pub search: String,
    pub picked: Vec<HostId>,
    /// What the arrow keys are on.
    cursor: Option<What>,
    /// What is being renamed, and the new name so far.
    rename: Option<(What, String, bool)>,
    pc_closed: bool,
    offset: f32,
}

enum Row {
    Host(Host, bool),
    Folder { id: HostId, name: String, closed: bool, count: usize },
    Empty(HostId),
    Pc { closed: bool, count: usize },
    Shell(String),
    Quick(Host),
    Note(String),
}

pub fn find_id() -> Id {
    Id::unique("find host")
}
pub fn keys_id() -> Id {
    Id::unique("host list")
}

/// A host for an address typed into the search box. None without a user name.
fn quick_host(text: &str) -> Option<Host> {
    let (user, address, port) = parse_address(text)?;
    Some(Host { name: address.clone(), address, port: port.unwrap_or(22), user: user?, color: 4, ..Host::default() })
}

impl App {
    fn host_rows(&self) -> Vec<Row> {
        let q = self.hosts.search.trim().to_lowercase();
        let hit = |h: &&Host| [&h.name, &h.address, &h.tag, &h.user].iter().any(|s| s.to_lowercase().contains(&q));
        let mut v = vec![];
        if q.is_empty() {
            v.extend(self.book.in_folder(None).into_iter().map(|h| Row::Host(h.clone(), false)));
            for f in &self.book.folders {
                let inside = self.book.in_folder(Some(f.id));
                v.push(Row::Folder { id: f.id, name: f.name.clone(), closed: f.closed, count: inside.len() });
                if !f.closed {
                    if inside.is_empty() {
                        v.push(Row::Empty(f.id));
                    }
                    v.extend(inside.into_iter().map(|h| Row::Host(h.clone(), true)));
                }
            }
            v.push(Row::Pc { closed: self.hosts.pc_closed, count: self.shells.len() });
            if !self.hosts.pc_closed {
                v.extend(self.shells.iter().map(|s| Row::Shell(s.name.clone())));
            }
            return v;
        }
        if let Some(h) = quick_host(&q).and(quick_host(&self.hosts.search)) {
            v.push(Row::Quick(h));
        }
        v.extend(self.book.hosts.iter().filter(hit).map(|h| Row::Host(h.clone(), false)));
        v.extend(self.shells.iter().filter(|s| s.name.to_lowercase().contains(&q)).map(|s| Row::Shell(s.name.clone())));
        if v.is_empty() {
            v.push(Row::Note(format!("Nothing here matches {}", self.hosts.search.trim())));
            v.push(Row::Note("To connect, type user@address".into()));
        }
        v
    }

    pub fn quick(&mut self, h: Host) {
        self.hosts.search.clear();
        let login = h.login();
        self.open(Spot::Quick(h.clone()));
        self.say_with(format!("Connecting to {login}"), "Save this host", move |a| a.dialogs.push_back(Dialog::host(Host { name: String::new(), ..h }, &a.book)));
    }

    pub fn new_host(&mut self, folder: Option<HostId>) {
        let color = self.book.hosts.len() % 4;
        self.dialogs.push_back(Dialog::host(Host { folder, color, ..Host::default() }, &self.book));
    }
    pub fn edit_open_host(&mut self, pane: u64) {
        if let Some(h) = self.host_of(pane) {
            self.dialogs.push_back(Dialog::host(h, &self.book));
        }
    }

    pub fn hosts_panel(&mut self, ui: &mut Ui, r: Rect) {
        let inner = r.shrink2(vec2(8.0, 0.0));
        let top = r.top() + 11.0;
        let search = Rect::from_min_size(pos2(inner.left(), top), vec2(inner.width() - 3.0, 34.0));
        let f = kit::field(ui, search, find_id(), &mut self.hosts.search, Field { hint: "Search, or type user@host", ..Default::default() });
        let (enter, esc, down) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape), i.key_pressed(Key::ArrowDown)));
        let rows = self.host_rows();
        if f.lost_focus() && enter {
            match rows.into_iter().next() {
                Some(Row::Quick(h)) => return self.quick(h),
                Some(Row::Host(h, _)) if !self.hosts.search.is_empty() => {
                    self.hosts.search.clear();
                    return self.open(Spot::Host(h.id));
                }
                Some(Row::Shell(n)) => {
                    self.hosts.search.clear();
                    return self.open(Spot::Local(n));
                }
                _ => return,
            }
        }
        if f.lost_focus() && esc {
            self.hosts.search.clear();
        }
        if f.has_focus() && down {
            ui.memory_mut(|m| m.request_focus(keys_id()));
        }

        let foot = Rect::from_min_max(pos2(inner.left(), r.bottom() - 44.0), pos2(inner.right() - 3.0, r.bottom() - 9.0));
        let half = (foot.width() - 6.0) / 2.0;
        if kit::button(ui, Rect::from_min_size(foot.min, vec2(half, foot.height())), Id::unique("new host"), "New host", Look::Plain).clicked() {
            self.new_host(None);
        }
        if kit::button(ui, Rect::from_min_size(foot.min + vec2(half + 6.0, 0.0), vec2(half, foot.height())), Id::unique("new folder"), "New folder", Look::Plain).clicked() {
            self.new_folder();
        }

        let view = Rect::from_min_max(pos2(r.left() + 4.0, search.bottom() + 9.0), pos2(r.right() - 3.0, foot.top() - 8.0));
        let bg = ui.interact(view, keys_id(), Sense::CLICK | Sense::FOCUSABLE);
        if bg.clicked() || bg.secondary_clicked() {
            self.hosts.picked.clear();
            ui.memory_mut(|m| m.request_focus(keys_id()));
        }
        if bg.secondary_clicked() {
            let at = ui.ctx().pointer_latest_pos().unwrap_or(view.center());
            self.menu = Some(Menu::new(at, vec![Item::new("New host", |a| a.new_host(None)), Item::new("New folder", |a| a.new_folder())]));
        }
        self.host_keys(ui, &rows, view);

        // Below the last row means the end of the top level.
        let at = ui.ctx().pointer_latest_pos().filter(|p| view.contains(*p));
        let moving_hosts = matches!(self.drag, Some(Drag::Hosts(_)));
        if moving_hosts && at.is_some() {
            self.drop = Some(Drop::Host { folder: None, before: None });
            if at.is_some_and(|p| p.y > view.top() + rows.len() as f32 * ROW - self.hosts.offset) {
                let y = (view.top() + rows.len() as f32 * ROW - self.hosts.offset).min(view.bottom() - 2.0);
                ui.painter().hline(view.x_range().shrink(8.0), y + 2.0, Stroke::new(2.0, LAMP));
            }
        }
        let mut offset = self.hosts.offset;
        kit::rows(ui, view, Id::unique("hosts"), &mut offset, rows.len(), ROW, |ui, i, r| self.host_row(ui, &rows[i], r.shrink2(vec2(4.0, 0.5))));
        if (moving_hosts || matches!(self.drag, Some(Drag::Folder(_)))) && let Some(p) = at {
            // Holding a drag near the top or bottom scrolls.
            let by = if p.y < view.top() + 24.0 { -6.0 } else if p.y > view.bottom() - 24.0 { 6.0 } else { 0.0 };
            if by != 0.0 {
                offset += by;
                ui.ctx().request_repaint();
            }
        }
        self.hosts.offset = offset;
    }

    fn host_row(&mut self, ui: &mut Ui, row: &Row, r: Rect) {
        let p = ui.painter().clone();
        let y = r.center().y;
        let at = ui.ctx().pointer_latest_pos().filter(|p| r.expand2(vec2(4.0, 0.5)).contains(*p) && ui.clip_rect().contains(*p));
        let menu_at = ui.ctx().pointer_latest_pos().unwrap_or(r.center());
        match row {
            Row::Note(t) => {
                kit::label(&p, r.left() + 9.0, y, r.width() - 12.0, t, theme::ui(14.0), MUTED);
            }
            Row::Empty(f) => {
                kit::label(&p, r.left() + 32.0, y, r.width() - 34.0, "Empty. Drag hosts here.", theme::ui(14.0), MUTED.gamma_multiply(0.8));
                if matches!(self.drag, Some(Drag::Hosts(_))) && at.is_some() {
                    self.drop = Some(Drop::Host { folder: Some(*f), before: None });
                    p.rect_stroke(r, 5.0, Stroke::new(1.5, LAMP), StrokeKind::Inside);
                }
            }
            Row::Quick(h) => {
                let resp = ui.interact(r, Id::unique("quick"), Sense::CLICK);
                p.rect_filled(r, 5.0, if resp.hovered() { kit::mix(RAISED, TEXT, 0.08) } else { RAISED });
                p.circle_filled(pos2(r.left() + 18.0, y), 4.5, LAMP);
                kit::label(&p, r.left() + 31.0, y, r.width() - 36.0, &format!("Connect to {}", h.login()), bold(15.0), TEXT);
                if resp.clicked() {
                    self.quick(h.clone());
                }
            }
            Row::Pc { closed, count } => {
                let resp = ui.interact(r, Id::unique("pc"), Sense::CLICK);
                self.group(ui, r, "This PC", *closed, *count, resp.hovered());
                if resp.clicked() {
                    self.hosts.pc_closed = !closed;
                }
                if resp.secondary_clicked() {
                    self.menu = Some(Menu::new(menu_at, vec![Item::new("Show files on this PC", |a| a.show_pc_files())]));
                }
            }
            Row::Shell(name) => {
                let resp = ui.interact(r, Id::unique(("shell", name)), Sense::CLICK | Sense::DRAG);
                if resp.hovered() {
                    p.rect_filled(r, 5.0, kit::HOVER);
                }
                p.circle_filled(pos2(r.left() + 18.0, y), 4.5, SKY);
                kit::label(&p, r.left() + 32.0, y, r.width() - 36.0, name, bold(15.0), TEXT);
                let n = name.clone();
                if resp.drag_started() {
                    self.drag = Some(Drag::Shell(n));
                } else if resp.clicked() {
                    self.open(Spot::Local(n));
                } else if resp.secondary_clicked() {
                    let (m, live) = (n.clone(), self.live());
                    self.menu = Some(Menu::new(
                        menu_at,
                        vec![
                            Item::new("Open in new tab", move |a| a.open(Spot::Local(n))),
                            Item::new("Open beside current", move |a| a.open_beside(Spot::Local(m), live.unwrap(), Side::Right)).only_if(live.is_some()),
                        ],
                    ));
                }
            }
            Row::Folder { id, name, closed, count } => self.folder_row(ui, r, *id, name, *closed, *count, at),
            Row::Host(h, inside) => self.saved_row(ui, r, h, *inside, at),
        }
    }

    fn group(&self, ui: &Ui, r: Rect, name: &str, closed: bool, count: usize, hot: bool) {
        let p = ui.painter();
        let c = if hot { TEXT } else { MUTED };
        kit::icon(p, pos2(r.left() + 9.0, r.center().y + 1.0), if closed { Icon::Shut } else { Icon::Open }, c);
        let end = kit::label(p, r.left() + 20.0, r.center().y, r.width() - 70.0, name, theme::ui(15.0), c);
        kit::label(p, end + 7.0, r.center().y - 0.5, 40.0, &count.to_string(), theme::ui(13.0), MUTED);
    }

    #[allow(clippy::too_many_arguments)]
    fn folder_row(&mut self, ui: &mut Ui, r: Rect, id: HostId, name: &str, closed: bool, count: usize, at: Option<egui::Pos2>) {
        if self.renaming(What::Folder(id)) {
            return self.rename_field(ui, Rect::from_min_max(pos2(r.left() + 18.0, r.top() + 1.0), pos2(r.right(), r.bottom() - 1.0)));
        }
        let resp = ui.interact(r, Id::unique(("folder", id)), Sense::CLICK | Sense::DRAG);
        let hot = resp.contains_pointer() && self.drag.is_none();
        if self.hosts.cursor == Some(What::Folder(id)) && ui.memory(|m| m.has_focus(keys_id())) {
            ui.painter().rect_filled(r, 5.0, kit::HOVER);
        }
        self.group(ui, r, name, closed, count, hot);
        let more = Rect::from_center_size(pos2(r.right() - 15.0, r.center().y), vec2(26.0, 24.0));
        let dots = hot && kit::icon_button(ui, more, resp.id.with("more"), Icon::More, "", MUTED, true);
        if resp.secondary_clicked() || dots {
            let pos = if dots { more.left_bottom() } else { ui.ctx().pointer_latest_pos().unwrap_or(r.center()) };
            self.menu = Some(Menu::new(pos, self.folder_items(id)));
        } else if resp.clicked() {
            if let Some(f) = self.book.folder_mut(id) {
                f.closed = !closed;
            }
            self.hosts.cursor = Some(What::Folder(id));
            self.dirty = true;
            ui.memory_mut(|m| m.request_focus(keys_id()));
        }
        if resp.drag_started() {
            self.drag = Some(Drag::Folder(id));
        }
        match (&self.drag, at) {
            (Some(Drag::Hosts(_)), Some(_)) => {
                self.drop = Some(Drop::Host { folder: Some(id), before: None });
                ui.painter().rect(r, 5.0, LAMP.gamma_multiply(0.12), Stroke::new(1.5, LAMP), StrokeKind::Inside);
            }
            (Some(Drag::Folder(f)), Some(p)) if *f != id => {
                let after = p.y > r.center().y;
                self.drop = Some(Drop::Folder { target: id, after });
                ui.painter().hline(r.x_range(), if after { r.bottom() } else { r.top() }, Stroke::new(2.0, LAMP));
            }
            _ => {}
        }
    }

    fn saved_row(&mut self, ui: &mut Ui, r: Rect, h: &Host, inside: bool, at: Option<egui::Pos2>) {
        let id = h.id;
        if self.renaming(What::Host(id)) {
            return self.rename_field(ui, Rect::from_min_max(pos2(r.left() + 26.0, r.top() + 1.0), pos2(r.right(), r.bottom() - 1.0)));
        }
        let resp = ui.interact(r, Id::unique(("host", id)), Sense::CLICK | Sense::DRAG);
        let p = ui.painter().clone();
        let picked = self.hosts.picked.contains(&id);
        let here = self.live().and_then(|l| self.host_of(l)).is_some_and(|o| o.id == id && id != 0);
        let hot = resp.contains_pointer() && self.drag.is_none();
        if picked {
            p.rect_filled(r, 5.0, RAISED);
            p.rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), 2.0, LAMP);
        } else if hot || self.hosts.cursor == Some(What::Host(id)) && ui.memory(|m| m.has_focus(keys_id())) {
            p.rect_filled(r, 5.0, kit::HOVER);
        }
        let x = r.left() + if inside { 18.0 } else { 14.0 };
        let y = r.center().y;
        p.circle_filled(pos2(x, y), 4.5, theme::host(h.color));
        let more = Rect::from_center_size(pos2(r.right() - 15.0, y), vec2(26.0, 24.0));
        let dots = hot && kit::icon_button(ui, more, resp.id.with("more"), Icon::More, "", MUTED, true);
        let right = if hot { more.left() - 2.0 } else { r.right() - 8.0 };
        let want = p.layout_no_wrap(h.name.clone(), bold(15.0), TEXT).size().x;
        // The name comes first; the tag shows in what is left.
        let end = kit::label(&p, x + 14.0, y, right - x - 14.0, &h.name, bold(15.0), if here { theme::host(h.color) } else { TEXT });
        if right - end > 30.0 && x + 14.0 + want <= right {
            kit::label_right(&p, right, y - 0.5, right - end - 10.0, &h.tag, theme::ui(13.0), MUTED);
        }

        if resp.drag_started() {
            if !picked {
                self.hosts.picked = vec![id];
            }
            // In the order they are listed, not the order they were picked.
            let v = self.book.hosts.iter().filter(|o| self.hosts.picked.contains(&o.id)).map(|o| o.id).collect();
            self.drag = Some(Drag::Hosts(v));
        } else if resp.secondary_clicked() || dots {
            if !picked {
                self.hosts.picked = vec![id];
            }
            self.hosts.cursor = Some(What::Host(id));
            ui.memory_mut(|m| m.request_focus(keys_id()));
            let pos = if dots { more.left_bottom() } else { ui.ctx().pointer_latest_pos().unwrap_or(r.center()) };
            self.menu = Some(Menu::new(pos, self.host_items(id)));
        } else if resp.clicked() {
            self.hosts.cursor = Some(What::Host(id));
            if ui.input(|i| i.modifiers.ctrl) {
                match self.hosts.picked.iter().position(|p| *p == id) {
                    Some(i) => _ = self.hosts.picked.remove(i),
                    None => self.hosts.picked.push(id),
                }
                ui.memory_mut(|m| m.request_focus(keys_id()));
            } else {
                self.hosts.picked.clear();
                self.hosts.search.clear();
                self.open(Spot::Host(id));
            }
        }
        if resp.hovered() && self.drag.is_none() && self.menu.is_none() {
            resp.on_hover_text(h.login());
        }

        if let (Some(Drag::Hosts(ids)), Some(pos)) = (&self.drag, at) {
            let folder = h.folder;
            let after = pos.y > y;
            let order: Vec<HostId> = self.book.in_folder(folder).iter().map(|h| h.id).filter(|i| !ids.contains(i)).collect();
            let before = if ids.contains(&id) {
                // Over one being moved: stay before whatever follows it.
                let all = self.book.in_folder(folder);
                let i = all.iter().position(|h| h.id == id).unwrap_or(0);
                all[i..].iter().map(|h| h.id).find(|i| !ids.contains(i))
            } else if after {
                order.iter().skip_while(|i| **i != id).nth(1).copied()
            } else {
                Some(id)
            };
            self.drop = Some(Drop::Host { folder, before });
            p.hline(r.x_range(), if after { r.bottom() } else { r.top() }, Stroke::new(2.0, LAMP));
        }
    }

    // ---- Renaming, in place

    fn renaming(&self, w: What) -> bool {
        self.hosts.rename.as_ref().is_some_and(|r| r.0 == w)
    }
    pub fn start_rename(&mut self, w: What) {
        let name = match w {
            What::Host(id) => self.book.host(id).map(|h| h.name.clone()),
            What::Folder(id) => self.book.folder(id).map(|f| f.name.clone()),
        };
        self.hosts.rename = name.map(|n| (w, n, true));
    }
    fn rename_field(&mut self, ui: &mut Ui, r: Rect) {
        let id = Id::unique("rename host");
        let Some((what, text, fresh)) = &mut self.hosts.rename else { return };
        if *fresh && kit::takes_focus(ui) {
            *fresh = false;
            ui.memory_mut(|m| m.request_focus(id));
            kit::select_text(ui.ctx(), id, text.chars().count());
        }
        let f = kit::field(ui, r, id, text, Field::default());
        if !f.lost_focus() {
            return;
        }
        let (what, text) = (*what, text.clone());
        self.hosts.rename = None;
        ui.memory_mut(|m| m.request_focus(keys_id()));
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            return;
        }
        let r = match what {
            What::Host(id) => self.book.rename_host(id, &text),
            What::Folder(id) => self.book.rename_folder(id, &text),
        };
        self.dirty = true;
        if let Err(e) = r {
            self.say(e);
        }
    }

    // ---- Changing the list

    pub fn new_folder(&mut self) {
        self.hosts.search.clear();
        if let Ok(id) = self.book.add_folder(&self.book.free_folder_name()) {
            self.dirty = true;
            self.start_rename(What::Folder(id));
            let n = self.host_rows().iter().position(|r| matches!(r, Row::Folder { id: f, .. } if *f == id)).unwrap_or(0);
            self.hosts.offset = self.hosts.offset.max(n as f32 * ROW - 200.0);
        }
    }

    pub fn move_hosts(&mut self, ids: Vec<HostId>, folder: Option<HostId>, before: Option<HostId>) {
        let was: Vec<_> = self.book.hosts.iter().map(|h| (h.id, h.folder)).collect();
        let old = self.book.snapshot();
        let changed = ids.iter().any(|i| self.book.host(*i).is_some_and(|h| h.folder != folder));
        self.book.move_hosts(&ids, folder, before);
        if was == self.book.hosts.iter().map(|h| (h.id, h.folder)).collect::<Vec<_>>() {
            return;
        }
        self.dirty = true;
        let what = match &ids[..] {
            [one] => self.book.host(*one).map(|h| h.name.clone()).unwrap_or_default(),
            many => format!("{} hosts", many.len()),
        };
        let to = folder.and_then(|f| self.book.folder(f)).map_or("the top level".into(), |f| f.name.clone());
        let text = if changed { format!("{what} moved to {to}.") } else { format!("{what} moved.") };
        self.say_with(text, "Undo", move |a| {
            a.book.restore(old);
            a.dirty = true;
        });
        self.hosts.picked.clear();
    }

    pub fn ask_delete_hosts(&mut self, ids: Vec<HostId>) {
        let name = match &ids[..] {
            [] => return,
            [one] => self.book.host(*one).map(|h| h.name.clone()).unwrap_or_default(),
            many => format!("{} hosts", many.len()),
        };
        let open = self.panes.values().any(|p| matches!(p.spot, Spot::Host(h) if ids.contains(&h)));
        let text = if open { "Its open terminals stay connected until you close them." } else { "Nothing on the server itself is changed." };
        let done = format!("{name} deleted.");
        self.dialogs.push_back(Dialog::confirm(
            &format!("Delete {name}?"),
            text,
            vec![("Delete", Look::Danger, Box::new(move |a: &mut App| {
                a.undoable(&done);
                a.book.delete_hosts(&ids);
                a.hosts.picked.clear();
            }))],
        ));
    }

    pub fn ask_delete_folder(&mut self, id: HostId) {
        let Some(f) = self.book.folder(id) else { return };
        let (name, n) = (f.name.clone(), self.book.in_folder(Some(id)).len());
        let done = format!("Folder {name} deleted.");
        let go = move |keep: bool, done: String| -> kit::Do {
            Box::new(move |a: &mut App| {
                a.undoable(&done);
                a.book.delete_folder(id, keep);
            })
        };
        if n == 0 {
            return go(true, done)(self);
        }
        let hosts = if n == 1 { "1 host".into() } else { format!("{n} hosts") };
        self.dialogs.push_back(Dialog::confirm(
            &format!("Delete the folder {name}?"),
            &format!("It has {hosts} in it. If you keep the hosts, they move to the top of the list."),
            vec![
                (&format!("Delete folder and {hosts}"), Look::Danger, go(false, done.clone())),
                ("Keep the hosts", Look::Plain, go(true, done)),
            ],
        ));
    }

    fn host_items(&self, id: HostId) -> Vec<Item> {
        let ids = self.hosts.picked.clone();
        let live = self.live();
        if ids.len() > 1 {
            let (a, b, c) = (ids.clone(), ids.clone(), ids.clone());
            return vec![
                Item::new(format!("Open all {} in tabs", ids.len()), move |s| a.into_iter().for_each(|h| s.open(Spot::Host(h)))),
                Item::new("Move to folder", move |s| s.folder_menu(b)).line(),
                Item::new(format!("Delete {} hosts", ids.len()), move |s| s.ask_delete_hosts(c)).danger().line(),
            ];
        }
        vec![
            Item::new("Open in new tab", move |a| a.open(Spot::Host(id))).hint("Enter"),
            Item::new("Open beside current", move |a| a.open_beside(Spot::Host(id), live.unwrap(), Side::Right)).only_if(live.is_some()),
            Item::new("Edit", move |a| {
                if let Some(h) = a.book.host(id).cloned() {
                    a.dialogs.push_back(Dialog::host(h, &a.book));
                }
            })
            .line(),
            Item::new("Rename", move |a| a.start_rename(What::Host(id))).hint("F2"),
            Item::new("Duplicate", move |a| {
                if let Some(h) = a.book.host(id).cloned() {
                    let name = (1..)
                        .map(|i| if i == 1 { format!("{} copy", h.name) } else { format!("{} copy {i}", h.name) })
                        .find(|n| !a.book.hosts.iter().any(|h| h.name.eq_ignore_ascii_case(n)));
                    let copy = Host { id: 0, name: name.unwrap(), has_secret: false, ..h };
                    a.dialogs.push_back(Dialog::host(copy, &a.book));
                }
            }),
            Item::new("Move to folder", move |a| a.folder_menu(vec![id])),
            Item::new("Delete", move |a| a.ask_delete_hosts(vec![id])).hint("Del").danger().line(),
        ]
    }

    /// Lists the folders, at the same place as the menu it came from.
    fn folder_menu(&mut self, ids: Vec<HostId>) {
        let at = self.ctx.pointer_latest_pos().unwrap_or(pos2(200.0, 200.0));
        let now = ids.first().and_then(|i| self.book.host(*i)).map(|h| h.folder);
        let mut items: Vec<Item> = self
            .book
            .folders
            .iter()
            .map(|f| {
                let (ids, id) = (ids.clone(), f.id);
                Item::new(f.name.clone(), move |a| a.move_hosts(ids, Some(id), None)).tick(now == Some(Some(id)))
            })
            .collect();
        let top = ids.clone();
        items.push(Item::new("Top level, no folder", move |a| a.move_hosts(top, None, None)).tick(now == Some(None)).line());
        items.push(Item::new("New folder", move |a| {
            if let Ok(f) = a.book.add_folder(&a.book.free_folder_name()) {
                a.move_hosts(ids, Some(f), None);
                a.start_rename(What::Folder(f));
            }
        }));
        self.menu = Some(Menu::new(at, items));
    }

    fn folder_items(&self, id: HostId) -> Vec<Item> {
        let hosts: Vec<HostId> = self.book.in_folder(Some(id)).iter().map(|h| h.id).collect();
        let any = !hosts.is_empty();
        vec![
            Item::new("New host here", move |a| a.new_host(Some(id))),
            Item::new("Open all in tabs", move |a| hosts.into_iter().for_each(|h| a.open(Spot::Host(h)))).only_if(any),
            Item::new("Rename", move |a| a.start_rename(What::Folder(id))).hint("F2").line(),
            Item::new("Delete folder", move |a| a.ask_delete_folder(id)).hint("Del").danger(),
        ]
    }

    fn host_keys(&mut self, ui: &Ui, rows: &[Row], view: Rect) {
        let id = keys_id();
        if !ui.memory(|m| m.has_focus(id)) || !self.dialogs.is_empty() || self.menu.is_some() {
            return;
        }
        kit::hold_keys(ui, id);
        let whats: Vec<(usize, What)> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match r {
                Row::Host(h, _) => Some((i, What::Host(h.id))),
                Row::Folder { id, .. } => Some((i, What::Folder(*id))),
                _ => None,
            })
            .collect();
        let now = self.hosts.cursor.and_then(|c| whats.iter().position(|w| w.1 == c));
        let hit = |k: Key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let step = if hit(Key::ArrowDown) { 1 } else if hit(Key::ArrowUp) { -1 } else { 0 };
        if step != 0 && !whats.is_empty() {
            let i = now.map_or(0, |n| (n as i32 + step).clamp(0, whats.len() as i32 - 1) as usize);
            self.hosts.cursor = Some(whats[i].1);
            self.hosts.picked = if let What::Host(h) = whats[i].1 { vec![h] } else { vec![] };
            kit::reveal(&mut self.hosts.offset, view.height(), ROW, whats[i].0);
            return;
        }
        if hit(Key::Escape) {
            self.hosts.picked.clear();
            return self.focus_terminal();
        }
        if hit(Key::Tab) {
            return self.focus_terminal();
        }
        let Some(what) = now.map(|n| whats[n].1) else { return };
        let (fold, unfold) = (hit(Key::ArrowLeft), hit(Key::ArrowRight));
        if let (What::Folder(f), true) = (what, fold || unfold) {
            if let Some(f) = self.book.folder_mut(f) {
                f.closed = fold;
            }
            self.dirty = true;
        }
        if hit(Key::Enter) {
            match what {
                What::Host(h) => self.open(Spot::Host(h)),
                What::Folder(f) => {
                    if let Some(f) = self.book.folder_mut(f) {
                        f.closed = !f.closed;
                    }
                    self.dirty = true;
                }
            }
        } else if hit(Key::F2) {
            self.start_rename(what);
        } else if hit(Key::Delete) {
            match what {
                What::Host(h) => {
                    let ids = if self.hosts.picked.contains(&h) { self.hosts.picked.clone() } else { vec![h] };
                    self.ask_delete_hosts(ids);
                }
                What::Folder(f) => self.ask_delete_folder(f),
            }
        }
    }
}
