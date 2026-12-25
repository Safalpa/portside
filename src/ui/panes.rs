//! The middle of the window: the split terminals of the current tab.

use super::kit::{self, Icon, Look, Menu};
use super::theme::{self, *};
use super::{App, Body, Drag, Drop};
use crate::layout::{self, Dir, PaneId, Side};
use crate::ssh::State;
use crate::store::Spot;
use egui::{Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::time::{Duration, Instant};

const HEAD: f32 = 26.0;

impl App {
    /// The connection is over, until someone connects again.
    pub fn over(&self, id: PaneId) -> bool {
        self.panes.get(&id).and_then(|p| p.link()).is_some_and(|l| matches!(l.state(), State::Closed { .. }))
    }
    pub fn connect_again(&mut self, id: PaneId) {
        let (host, over) = (self.host_of(id), self.over(id));
        let Some(p) = self.panes.get(&id) else { return };
        let Some(link) = p.link() else { return };
        // The host may have been edited since, for example to fix the address.
        match host.filter(|h| *h != link.host) {
            Some(h) if over => {
                let (slot, term) = (p.slot, p.term.clone());
                let link = crate::ssh::Link::open(self.shared.clone(), id, h, slot, term);
                let p = self.panes.get_mut(&id).unwrap();
                p.files = None;
                p.body = Body::Ssh(link);
            }
            _ => link.retry(),
        }
    }

    pub fn centre(&mut self, ui: &mut Ui, area: Rect) {
        ui.painter().rect_filled(area, 0.0, BASE);
        let Some(tab) = self.tab() else { return self.empty(ui, area) };
        let (panes, dividers) = tab.tree.arrange(area.shrink(3.0));
        let many = panes.len() > 1;
        let live = tab.focus;
        for (id, r) in panes {
            self.pane(ui, id, r, live == id, many);
        }
        for d in dividers {
            let id = Id::unique(("divider", self.cur, &d.path));
            let hit = d.rect.expand(2.0);
            let (at, even) = kit::divider(ui, hit, d.rect, id, d.dir == Dir::Row, "Drag to resize, double-click to even out");
            let Some(t) = self.tabs.get_mut(self.cur) else { return };
            if let Some(p) = at {
                let v = match d.dir {
                    Dir::Row => (p.x - d.area.left() - layout::GAP / 2.0) / (d.area.width() - layout::GAP),
                    Dir::Col => (p.y - d.area.top() - layout::GAP / 2.0) / (d.area.height() - layout::GAP),
                };
                t.tree.set_ratio(&d.path, v);
            }
            if even {
                t.tree.set_ratio(&d.path, 0.5);
            }
        }
    }

    fn empty(&mut self, ui: &mut Ui, area: Rect) {
        let c = area.center();
        let p = ui.painter().clone();
        let (title, text) = if self.book.hosts.is_empty() {
            ("No hosts yet", "Add a server once and it is one click away from then on.")
        } else {
            ("Nothing open", "Click a host on the left to connect.")
        };
        p.text(pos2(c.x, c.y - 52.0), egui::Align2::CENTER_CENTER, title, bold(22.0), TEXT);
        kit::centered(&p, pos2(c.x, c.y - 20.0), text, MUTED);
        let (a, b) = (kit::button_width(ui, "New host"), kit::button_width(ui, "PowerShell on this PC"));
        let left = c.x - (a + b + 10.0) / 2.0;
        if kit::button(ui, Rect::from_min_size(pos2(left, c.y + 8.0), vec2(a, 36.0)), Id::unique("empty new"), "New host", Look::Main).clicked() {
            self.later(|a| a.new_host(None));
        }
        if kit::button(ui, Rect::from_min_size(pos2(left + a + 10.0, c.y + 8.0), vec2(b, 36.0)), Id::unique("empty ps"), "PowerShell on this PC", Look::Plain).clicked() {
            self.later(|a| a.open(Spot::Local("PowerShell".into())));
        }
    }

    fn pane(&mut self, ui: &mut Ui, id: PaneId, r: Rect, live: bool, many: bool) {
        let head = Rect::from_min_size(r.min, vec2(r.width(), HEAD));
        let mut body = Rect::from_min_max(pos2(r.left(), head.bottom()), r.max);
        self.head(ui, id, head, live || self.type_all);

        let state = self.panes.get(&id).and_then(|p| p.link()).map(|l| l.state());
        let mut dim = false;
        if let Some(s) = state {
            let bar = Rect::from_min_size(body.min, vec2(body.width(), 40.0));
            match s {
                State::Ready => {}
                State::Connecting => {
                    body.min.y = bar.bottom();
                    ui.painter().rect_filled(bar, 0.0, PANEL);
                    let who = self.host_of(id).map(|h| h.login()).unwrap_or_default();
                    kit::label(ui.painter(), bar.left() + 12.0, bar.center().y, bar.width() - 24.0, &format!("Connecting to {who}"), theme::ui(14.5), MUTED);
                }
                State::Lost { why, retry } => {
                    body.min.y = bar.bottom();
                    dim = true;
                    let left = retry.saturating_duration_since(Instant::now());
                    ui.ctx().request_repaint_after(Duration::from_millis(left.subsec_millis() as u64 + 20));
                    let why = why.trim_end_matches('.');
                    let text = format!("{why}. Reconnecting in {} s", left.as_secs() + 1);
                    if self.banner(ui, id, bar, &text, true, &["Reconnect now"]) == Some(0) {
                        self.connect_again(id);
                    }
                }
                State::Closed { why } => {
                    body.min.y = bar.bottom();
                    dim = true;
                    let ended = why == "Session ended.";
                    let names: &[&str] = if ended { &["Connect again", "Close"] } else { &["Try again", "Edit host", "Close"] };
                    match self.banner(ui, id, bar, &why, !ended, names).map(|i| names[i]) {
                        Some("Edit host") => self.later(move |a| a.edit_open_host(id)),
                        Some("Close") => self.later(move |a| a.close_pane(id)),
                        Some(_) => self.connect_again(id),
                        None => {}
                    }
                }
            }
        }
        if body.height() > 24.0 {
            self.terminal(ui, id, body, live);
        }
        if dim {
            ui.painter().rect_filled(body, 0.0, DEEP.gamma_multiply(0.55));
        }
        if many && (live || self.type_all) {
            let c = self.pane_color(id);
            ui.painter().rect_stroke(r, 0.0, Stroke::new(1.0, c.gamma_multiply(0.5)), StrokeKind::Inside);
        }

        // Somewhere to drop a terminal or a host.
        let dragging = match &self.drag {
            Some(Drag::Pane(p)) => *p != id,
            Some(Drag::Hosts(_) | Drag::Shell(_)) => true,
            _ => false,
        };
        if dragging && let Some(at) = ui.ctx().pointer_latest_pos().filter(|p| r.contains(*p)) {
            let mut side = layout::side_at(r, at);
            if side == Side::Middle && !matches!(self.drag, Some(Drag::Pane(_))) {
                side = Side::Right;
            }
            self.drop = Some(Drop::Pane(id, side));
            let to = layout::half(r, side);
            ui.painter().rect(to, 0.0, LAMP.gamma_multiply(0.18), Stroke::new(2.0, LAMP), StrokeKind::Inside);
        }
    }

    fn head(&mut self, ui: &mut Ui, id: PaneId, r: Rect, lit: bool) {
        let resp = ui.interact(r, Id::unique(("head", id)), Sense::CLICK | Sense::DRAG);
        let resp = resp.on_hover_cursor(egui::CursorIcon::Grab);
        if resp.drag_started() {
            self.drag = Some(Drag::Pane(id));
        }
        if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.any_pressed()) {
            self.focus_pane(id);
        }
        if resp.secondary_clicked() {
            self.menu = Some(Menu::new(ui.ctx().pointer_latest_pos().unwrap_or(r.center()), self.terminal_items(id)));
        }
        let c = self.pane_color(id);
        let (bg, fg, dot) = if lit { (c, ON_COLOR, ON_COLOR) } else { (PANEL, MUTED, c) };
        ui.painter().rect_filled(r, 0.0, bg);
        let y = r.center().y;
        let mut x = r.right() - 16.0;
        for (i, icon, tip) in [(0, Icon::Close, "Close"), (1, Icon::SplitDown, "Split down"), (2, Icon::SplitRight, "Split right")] {
            // The name matters more than the buttons in a narrow terminal.
            if x < r.left() + 70.0 && i > 0 {
                break;
            }
            let b = Rect::from_center_size(pos2(x, y), vec2(24.0, 22.0));
            if kit::icon_button(ui, b, resp.id.with(i), icon, tip, fg, true) {
                self.later(move |a| match i {
                    0 => a.close_pane(id),
                    1 => a.split(id, Side::Bottom),
                    _ => a.split(id, Side::Right),
                });
            }
            x -= 25.0;
        }
        let p = ui.painter();
        p.circle_filled(pos2(r.left() + 14.0, y), 4.5, dot);
        let from = r.left() + 27.0;
        let end = kit::label(p, from, y, x - from, &self.pane_name(id), if lit { bold(14.0) } else { theme::ui(14.0) }, fg);
        if self.type_all && x - end > 130.0 {
            kit::label(p, end + 12.0, y, x - end - 12.0, "receiving your typing", theme::ui(13.0), fg);
        }
    }

    /// A strip above a terminal that isn't connected. Returns the button pressed.
    fn banner(&mut self, ui: &mut Ui, id: PaneId, r: Rect, text: &str, bad: bool, buttons: &[&str]) -> Option<usize> {
        let (bg, fg) = if bad { (CORAL, ON_CORAL) } else { (RAISED, TEXT) };
        ui.painter().rect_filled(r, 0.0, bg);
        let mut x = r.right() - 8.0;
        let mut hit = None;
        for (i, b) in buttons.iter().enumerate().rev() {
            let w = kit::button_width(ui, b);
            x -= w;
            if x < r.left() + 4.0 {
                break;
            }
            let place = Rect::from_min_size(pos2(x, r.center().y - 14.0), vec2(w, 28.0));
            if kit::button(ui, place, Id::unique(("banner", id, i)), b, Look::Dark).clicked() {
                hit = Some(i);
            }
            x -= 6.0;
        }
        let resp = ui.interact(Rect::from_min_max(r.min, pos2(x, r.bottom())), Id::unique(("banner text", id)), Sense::HOVER);
        kit::label(ui.painter(), r.left() + 12.0, r.center().y, x - r.left() - 16.0, text, bold(14.0), fg);
        resp.on_hover_text(text);
        hit
    }
}
