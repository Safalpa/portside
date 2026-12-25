//! Small building blocks: icons, buttons, text fields, scrolling lists and menus.

use super::theme::*;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, EventFilter, FontId, Frame, Galley, Id, Painter, PointerButton, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, pos2, text::LayoutJob, vec2,
};
use std::sync::Arc;

pub const HOVER: Color32 = Color32::from_rgba_premultiplied(15, 15, 15, 15);

/// One line of text, cut with "…" when it doesn't fit.
pub fn elided(p: &Painter, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    p.layout_job(job)
}

/// Text starting at `x`, centred on `y`, no wider than `width`. Returns where it ended.
pub fn label(p: &Painter, x: f32, y: f32, width: f32, text: &str, font: FontId, color: Color32) -> f32 {
    if width < 6.0 || text.is_empty() {
        return x;
    }
    let g = elided(p, text, font, color, width);
    let end = x + g.size().x;
    p.galley(pos2(x, y - g.size().y / 2.0), g, color);
    end
}
/// Text ending at `x`. Returns where it starts.
pub fn label_right(p: &Painter, x: f32, y: f32, width: f32, text: &str, font: FontId, color: Color32) -> f32 {
    if width < 6.0 || text.is_empty() {
        return x;
    }
    let g = elided(p, text, font, color, width);
    let start = x - g.size().x;
    p.galley(pos2(start, y - g.size().y / 2.0), g, color);
    start
}

/// Text over several lines. Returns its height.
pub fn paragraph(p: &Painter, at: Pos2, width: f32, text: &str, color: Color32) -> f32 {
    let g = p.layout(text.to_owned(), ui(14.5), color, width);
    let h = g.size().y;
    p.galley(at, g, color);
    h
}
pub fn paragraph_height(p: &Painter, width: f32, text: &str) -> f32 {
    p.layout(text.to_owned(), ui(14.5), TEXT, width).size().y
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Icon {
    PanelLeft,
    PanelRight,
    Plus,
    Close,
    SplitRight,
    SplitDown,
    Back,
    Forward,
    Up,
    Home,
    Refresh,
    More,
    Pin,
    Pinned,
    Open,
    Shut,
    Folder,
    File,
    Prev,
    Next,
    Retry,
    Check,
}

/// Draws an icon in an 17-unit box centred on `c`.
pub fn icon(p: &Painter, c: Pos2, i: Icon, color: Color32) {
    let at = |x: f32, y: f32| pos2(c.x + x - 8.5, c.y + y - 8.0);
    let s = Stroke::new(1.5, color);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|(x, y)| at(*x, *y)).collect(), s));
    };
    let frame = |r: Rect| p.rect_stroke(r, 1.5, s, StrokeKind::Middle);
    match i {
        Icon::PanelLeft | Icon::PanelRight => {
            let r = Rect::from_min_max(at(0.5, 1.0), at(16.5, 15.0));
            let side = if i == Icon::PanelLeft {
                Rect::from_min_max(r.min, pos2(r.left() + 5.5, r.bottom()))
            } else {
                Rect::from_min_max(pos2(r.right() - 5.5, r.top()), r.max)
            };
            p.rect_filled(side, 1.0, color);
            frame(r);
        }
        Icon::Plus => {
            line(&[(8.5, 4.0), (8.5, 12.0)]);
            line(&[(4.5, 8.0), (12.5, 8.0)]);
        }
        Icon::Close => {
            line(&[(4.5, 4.0), (12.5, 12.0)]);
            line(&[(12.5, 4.0), (4.5, 12.0)]);
        }
        Icon::SplitRight => {
            frame(Rect::from_min_max(at(1.0, 2.0), at(16.0, 14.0)));
            line(&[(8.5, 2.0), (8.5, 14.0)]);
        }
        Icon::SplitDown => {
            frame(Rect::from_min_max(at(1.0, 2.0), at(16.0, 14.0)));
            line(&[(1.0, 8.0), (16.0, 8.0)]);
        }
        Icon::Back => line(&[(10.5, 3.0), (5.5, 8.0), (10.5, 13.0)]),
        Icon::Forward => line(&[(6.5, 3.0), (11.5, 8.0), (6.5, 13.0)]),
        Icon::Up => {
            line(&[(8.5, 13.5), (8.5, 3.0)]);
            line(&[(4.0, 7.5), (8.5, 3.0), (13.0, 7.5)]);
        }
        Icon::Home => {
            line(&[(2.0, 8.0), (8.5, 2.5), (15.0, 8.0)]);
            line(&[(4.0, 7.0), (4.0, 13.5), (13.0, 13.5), (13.0, 7.0)]);
        }
        Icon::Refresh | Icon::Retry => {
            let pts = (0..=20).map(|k| {
                let a = -0.6 - k as f32 / 20.0 * 5.0;
                at(8.5 + 5.5 * a.cos(), 8.0 + 5.5 * a.sin())
            });
            p.add(Shape::line(pts.collect(), s));
            line(&[(14.0, 1.8), (13.4, 5.2), (10.0, 4.6)]);
        }
        Icon::More => [3.5, 8.5, 13.5].iter().for_each(|x| {
            p.circle_filled(at(*x, 8.0), 1.5, color);
        }),
        Icon::Pin | Icon::Pinned => {
            let body = [(5.5, 1.5), (11.5, 1.5), (10.5, 2.0), (10.5, 6.0), (13.0, 9.0), (4.0, 9.0), (6.5, 6.0), (6.5, 2.0)];
            if i == Icon::Pinned {
                p.add(Shape::convex_polygon([(6.5, 1.5), (10.5, 1.5), (10.5, 6.0), (6.5, 6.0)].map(|(x, y)| at(x, y)).to_vec(), color, Stroke::NONE));
                p.add(Shape::convex_polygon([(6.5, 6.0), (10.5, 6.0), (13.0, 9.0), (4.0, 9.0)].map(|(x, y)| at(x, y)).to_vec(), color, Stroke::NONE));
            }
            p.add(Shape::closed_line(body.map(|(x, y)| at(x, y)).to_vec(), Stroke::new(1.3, color)));
            line(&[(8.5, 9.0), (8.5, 14.5)]);
        }
        Icon::Open => line(&[(5.0, 6.5), (8.5, 10.0), (12.0, 6.5)]),
        Icon::Shut => line(&[(7.0, 4.5), (10.5, 8.0), (7.0, 11.5)]),
        Icon::Folder => {
            p.rect_filled(Rect::from_min_max(at(1.5, 3.0), at(8.0, 7.0)), 1.0, color);
            p.rect_filled(Rect::from_min_max(at(1.5, 4.8), at(15.5, 13.8)), 1.2, color);
        }
        Icon::File => {
            let pts = [(4.0, 1.5), (10.0, 1.5), (13.5, 5.0), (13.5, 14.5), (4.0, 14.5)];
            p.add(Shape::convex_polygon(pts.map(|(x, y)| at(x, y)).to_vec(), color, Stroke::NONE));
        }
        Icon::Prev => line(&[(4.5, 10.0), (8.5, 6.0), (12.5, 10.0)]),
        Icon::Next => line(&[(4.5, 6.0), (8.5, 10.0), (12.5, 6.0)]),
        Icon::Check => line(&[(4.0, 8.2), (7.3, 11.5), (13.2, 4.8)]),
    }
}

fn ring(ui: &Ui, r: &Response, radius: f32) {
    if r.has_focus() {
        ui.painter().rect_stroke(r.rect.expand(1.0), radius, Stroke::new(2.0, LAMP), StrokeKind::Outside);
    }
}

pub fn icon_button(ui: &mut Ui, rect: Rect, id: Id, i: Icon, tip: &str, color: Color32, enabled: bool) -> bool {
    let r = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    if enabled && r.hovered() {
        ui.painter().rect_filled(rect, 5.0, HOVER);
    }
    icon(ui.painter(), rect.center(), i, if enabled { color } else { color.gamma_multiply(0.35) });
    ring(ui, &r, 5.0);
    let clicked = r.clicked();
    r.on_hover_text(tip);
    clicked
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Look {
    Plain,
    /// The one thing most people want here.
    Main,
    /// Deletes something.
    Danger,
    /// On a raised background, such as the AI bar.
    Dark,
    /// Only text, until pointed at.
    Quiet,
}

pub fn button_width(ui: &Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), bold(15.0), TEXT).size().x + 26.0
}

pub fn button(ui: &mut Ui, rect: Rect, id: Id, text: &str, look: Look) -> Response {
    let r = ui.interact(rect, id, Sense::click());
    let (bg, fg) = match look {
        Look::Plain => (RAISED, TEXT),
        Look::Main => (LAMP, ON_LAMP),
        Look::Danger => (CORAL, ON_CORAL),
        Look::Dark => (BASE, TEXT),
        Look::Quiet => (Color32::TRANSPARENT, MUTED),
    };
    let (bg, fg) = match (r.hovered(), look) {
        (true, Look::Quiet) => (HOVER, TEXT),
        (true, _) => (mix(bg, Color32::WHITE, 0.1), fg),
        _ => (bg, fg),
    };
    ui.painter().rect_filled(rect, 5.0, bg);
    let g = elided(ui.painter(), text, if look == Look::Quiet { self::ui(15.0) } else { bold(15.0) }, fg, rect.width() - 8.0);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    ring(ui, &r, 5.0);
    r
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Underlined text that does something.
pub fn link(ui: &mut Ui, x: f32, y: f32, id: Id, text: &str, font: FontId) -> (Response, f32) {
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, LAMP);
    let rect = Rect::from_min_size(pos2(x, y - g.size().y / 2.0), g.size());
    let r = ui.interact(rect.expand(4.0), id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, LAMP.gamma_multiply(if r.hovered() { 1.0 } else { 0.5 })));
    ui.painter().galley(rect.min, g, LAMP);
    ring(ui, &r, 4.0);
    (r, rect.right())
}

#[derive(Default, Clone)]
pub struct Field<'a> {
    pub hint: &'a str,
    pub password: bool,
    pub mono: bool,
    pub small: bool,
    /// Drawn as wrong.
    pub bad: bool,
}

/// A one-line text field.
pub fn field(ui: &mut Ui, rect: Rect, id: Id, text: &mut String, o: Field) -> Response {
    let focus = ui.memory(|m| m.has_focus(id));
    let line = if o.bad { CORAL } else if focus { LAMP } else { LINE };
    ui.painter().rect(rect, 5.0, DEEP, Stroke::new(1.0, line), StrokeKind::Inside);
    let size = if o.small { 13.5 } else { 15.0 };
    let font = if o.mono { mono(size) } else { self::ui(size) };
    let inner = rect.shrink2(vec2(9.0, 1.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).id_salt(id));
    child.set_clip_rect(ui.clip_rect().intersect(inner.expand(1.0)));
    let hint = egui::RichText::new(o.hint).color(MUTED.gamma_multiply(0.8)).font(font.clone());
    let edit = TextEdit::singleline(text)
        .id(id)
        .font(font)
        .text_color(TEXT)
        .hint_text(hint)
        .password(o.password)
        .frame(Frame::NONE)
        .margin(egui::Margin::ZERO)
        .align(Align2::LEFT_CENTER)
        .min_size(vec2(0.0, inner.height()))
        .desired_width(inner.width());
    let r = edit.show(&mut child).response.response;
    // Tabbing into a field selects what is in it, as everywhere in Windows.
    if r.gained_focus() && ui.memory(|m| m.focused_via()).is_some_and(|d| d != egui::FocusDirection::None) {
        select_text(ui.ctx(), id, text.chars().count());
        ui.ctx().request_repaint();
    }
    r
}

/// False for a moment after a menu or dialog closes, when nothing below it can take the keyboard yet.
pub fn takes_focus(ui: &Ui) -> bool {
    let ok = ui.memory(|m| m.allows_interaction(ui.layer_id()));
    if !ok {
        ui.ctx().request_repaint();
    }
    ok
}

/// Selects everything in a field, or the part before the extension.
pub fn select_text(ctx: &egui::Context, id: Id, upto: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut s = TextEdit::load_state(ctx, id).unwrap_or_default();
    s.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(upto))));
    TextEdit::store_state(ctx, id, s);
}

pub fn checkbox(ui: &mut Ui, at: Pos2, id: Id, on: &mut bool, text: &str) -> f32 {
    let g = ui.painter().layout_no_wrap(text.to_owned(), self::ui(14.5), TEXT);
    let rect = Rect::from_min_size(at, vec2(26.0 + g.size().x, 24.0));
    let r = ui.interact(rect, id, Sense::click());
    if r.clicked() {
        *on = !*on;
    }
    let b = Rect::from_center_size(pos2(at.x + 9.0, rect.center().y), Vec2::splat(17.0));
    let (bg, line) = if *on { (LAMP, LAMP) } else { (DEEP, if r.hovered() { MUTED } else { LINE }) };
    ui.painter().rect(b, 4.0, bg, Stroke::new(1.0, line), StrokeKind::Inside);
    if *on {
        icon(ui.painter(), b.center(), Icon::Check, ON_LAMP);
    }
    ui.painter().galley(pos2(at.x + 26.0, rect.center().y - g.size().y / 2.0), g, TEXT);
    ring(ui, &r, 4.0);
    rect.right()
}

/// Keeps the keyboard on `id`: Tab, arrows and Escape go to it instead of moving away.
pub fn hold_keys(ui: &Ui, id: Id) {
    ui.memory_mut(|m| m.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
}

/// A thin scrollbar over the content, taking no room. Returns the new offset while dragged.
pub fn thumb(ui: &mut Ui, view: Rect, id: Id, offset: f32, content: f32) -> Option<f32> {
    if content <= view.height() + 0.5 {
        return None;
    }
    let len = (view.height() * view.height() / content).max(28.0);
    let room = view.height() - len;
    let span = content - view.height();
    let zone = Rect::from_min_max(pos2(view.right() - 11.0, view.top()), view.max);
    let r = ui.interact(zone, id, Sense::CLICK | Sense::DRAG);
    let near = r.hovered() || r.dragged();
    let shown = near || ui.rect_contains_pointer(view);
    let grow = ui.ctx().animate_bool_with_time(id.with("w"), near, 0.12);
    let seen = ui.ctx().animate_bool_with_time(id.with("a"), shown, 0.2);
    let y = view.top() + room * (offset / span).clamp(0.0, 1.0);
    let w = 3.0 + 5.0 * grow;
    let bar = Rect::from_min_size(pos2(view.right() - 2.0 - w, y), vec2(w, len));
    let c = if r.dragged() { LAMP } else { MUTED };
    ui.painter().rect_filled(bar.shrink2(vec2(0.0, 2.0)), w / 2.0, c.gamma_multiply(0.25 + 0.5 * seen.max(0.3 * seen)));
    if r.dragged() || r.is_pointer_button_down_on() {
        let p = r.interact_pointer_pos()?;
        let grab = ui.data_mut(|d| {
            let g: &mut f32 = d.get_temp_mut_or_insert_with(id.with("grab"), || if bar.y_range().contains(p.y) { p.y - bar.top() } else { len / 2.0 });
            *g
        });
        return Some(((p.y - grab - view.top()) / room * span).clamp(0.0, span));
    }
    ui.data_mut(|d| d.remove::<f32>(id.with("grab")));
    None
}

/// A scrolling list of equal rows; draws only the ones in view.
pub fn rows(ui: &mut Ui, view: Rect, id: Id, offset: &mut f32, count: usize, row: f32, mut draw: impl FnMut(&mut Ui, usize, Rect)) {
    let content = count as f32 * row;
    if ui.rect_contains_pointer(view) {
        *offset -= ui.input(|i| if i.modifiers.ctrl { 0.0 } else { i.smooth_scroll_delta.y });
    }
    let max = (content - view.height()).max(0.0);
    *offset = offset.clamp(0.0, max);
    let first = (*offset / row) as usize;
    let last = (((*offset + view.height()) / row).ceil() as usize).min(count);
    let mut child = ui.new_child(UiBuilder::new().max_rect(view).id_salt(id));
    child.set_clip_rect(ui.clip_rect().intersect(view));
    for i in first..last {
        let r = Rect::from_min_size(pos2(view.left(), view.top() + i as f32 * row - *offset), vec2(view.width(), row));
        draw(&mut child, i, r);
    }
    if let Some(o) = thumb(&mut child, view, id.with("thumb"), *offset, content) {
        *offset = o;
    }
}

/// Scrolls just enough to show a row.
pub fn reveal(offset: &mut f32, view: f32, row: f32, i: usize) {
    let top = i as f32 * row;
    *offset = offset.min(top).max(top + row - view);
}

/// A line that can be dragged. Returns the pointer while it is, and whether it was double-clicked.
pub fn divider(ui: &mut Ui, hit: Rect, shown: Rect, id: Id, upright: bool, tip: &str) -> (Option<Pos2>, bool) {
    let r = ui.interact(hit, id, Sense::CLICK | Sense::DRAG);
    let c = if upright { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical };
    let r = r.on_hover_and_drag_cursor(c);
    if r.hovered() || r.dragged() {
        ui.painter().rect_filled(shown, 2.0, LAMP);
    }
    let out = (r.dragged_by(PointerButton::Primary).then(|| r.interact_pointer_pos()).flatten(), r.double_clicked());
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
    out
}

/// Work for the app to do once drawing is finished.
pub type Do = Box<dyn FnOnce(&mut super::App)>;

pub struct Item {
    pub text: String,
    pub hint: String,
    pub on: Option<Do>,
    pub danger: bool,
    pub line_before: bool,
    pub color: Option<Color32>,
    pub ticked: bool,
}
impl Item {
    pub fn new(text: impl Into<String>, f: impl FnOnce(&mut super::App) + 'static) -> Item {
        Item { text: text.into(), hint: String::new(), on: Some(Box::new(f)), danger: false, line_before: false, color: None, ticked: false }
    }
    pub fn hint(mut self, s: &str) -> Item {
        self.hint = s.into();
        self
    }
    pub fn danger(mut self) -> Item {
        self.danger = true;
        self
    }
    pub fn line(mut self) -> Item {
        self.line_before = true;
        self
    }
    pub fn tick(mut self, on: bool) -> Item {
        self.ticked = on;
        self
    }
    pub fn color(mut self, c: Color32) -> Item {
        self.color = Some(c);
        self
    }
    pub fn only_if(mut self, ok: bool) -> Item {
        if !ok {
            self.on = None;
        }
        self
    }
}

pub struct Menu {
    pub at: Pos2,
    pub items: Vec<Item>,
    pub cursor: Option<usize>,
    /// The first frame, when the click that opened it is still being handled.
    pub fresh: bool,
    pub min_width: f32,
}
impl Menu {
    pub fn new(at: Pos2, items: Vec<Item>) -> Menu {
        Menu { at, items, cursor: None, fresh: true, min_width: 0.0 }
    }

    /// Draws it. Returns true when it should close; a chosen item's work goes to `acts`.
    pub fn show(&mut self, ctx: &egui::Context, acts: &mut Vec<Do>) -> bool {
        let id = Id::unique("menu");
        let mut done = false;
        let screen = ctx.content_rect();
        egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(Pos2::ZERO).constrain(false).fade_in(false).show(ctx, |ui| {
            let p = ui.painter().clone();
            let w = self.items.iter().map(|i| {
                let t = p.layout_no_wrap(i.text.clone(), self::ui(15.0), TEXT).size().x;
                let h = if i.hint.is_empty() { 0.0 } else { 28.0 + p.layout_no_wrap(i.hint.clone(), self::ui(13.0), TEXT).size().x };
                t + h + 28.0
            });
            let mark = self.items.iter().any(|i| i.color.is_some() || i.ticked);
            let w = w.fold(150.0f32, f32::max).max(self.min_width) + if mark { 20.0 } else { 0.0 };
            let h = self.items.iter().map(|i| 31.0 + if i.line_before { 9.0 } else { 0.0 }).sum::<f32>() + 10.0;
            let x = self.at.x.min(screen.right() - w - 4.0).max(4.0);
            let y = if self.at.y + h > screen.bottom() - 4.0 { (self.at.y - h).max(4.0).min(screen.bottom() - h - 4.0).max(4.0) } else { self.at.y };
            let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
            // Anything outside closes it, without also pressing what is underneath.
            let out = ui.interact(screen, id.with("out"), Sense::CLICK | Sense::DRAG);
            ui.interact(rect, id.with("in"), Sense::CLICK);
            // A press on an item also counts as holding what is behind it, so look at where it is.
            let outside = ui.input(|i| i.pointer.interact_pos()).is_none_or(|p| !rect.contains(p));
            if !self.fresh && outside && (out.is_pointer_button_down_on() || out.clicked_by(PointerButton::Secondary)) {
                done = true;
            }
            p.rect_filled(rect.translate(vec2(0.0, 3.0)).expand(3.0), 10.0, Color32::from_black_alpha(70));
            p.rect(rect, 7.0, RAISED, Stroke::new(1.0, mix(LINE, MUTED, 0.3)), StrokeKind::Inside);
            let n = self.items.len();
            let (up, down, go, esc) = ui.input_mut(|i| {
                let none = egui::Modifiers::NONE;
                (i.consume_key(none, egui::Key::ArrowUp), i.consume_key(none, egui::Key::ArrowDown), i.consume_key(none, egui::Key::Enter), i.consume_key(none, egui::Key::Escape))
            });
            if up || down {
                let mut c = self.cursor.unwrap_or(if down { n - 1 } else { 0 });
                for _ in 0..n {
                    c = (c + if down { 1 } else { n - 1 }) % n;
                    if self.items[c].on.is_some() {
                        break;
                    }
                }
                self.cursor = Some(c);
            }
            done |= esc;
            let mut y = rect.top() + 5.0;
            for (k, i) in self.items.iter_mut().enumerate() {
                if i.line_before {
                    p.hline(rect.x_range().shrink(8.0), y + 4.0, Stroke::new(1.0, LINE));
                    y += 9.0;
                }
                let r = Rect::from_min_size(pos2(rect.left() + 5.0, y), vec2(w - 10.0, 31.0));
                y += 31.0;
                let on = i.on.is_some();
                let resp = ui.interact(r, id.with(k), if on { Sense::CLICK } else { Sense::HOVER });
                if resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
                    self.cursor = Some(k);
                }
                if self.cursor == Some(k) && on {
                    p.rect_filled(r, 5.0, HOVER);
                }
                let c = if !on { MUTED.gamma_multiply(0.55) } else if i.danger { CORAL } else { TEXT };
                let mut x = r.left() + 9.0;
                if let Some(dot) = i.color {
                    p.circle_filled(pos2(x + 5.0, r.center().y), 4.5, dot);
                }
                if i.ticked {
                    icon(&p, pos2(x + 5.0, r.center().y), Icon::Check, LAMP);
                }
                if mark {
                    x += 20.0;
                }
                label(&p, x, r.center().y, w, &i.text, self::ui(15.0), c);
                label_right(&p, r.right() - 9.0, r.center().y, w, &i.hint, self::ui(13.0), MUTED);
                if resp.clicked() || (go && self.cursor == Some(k)) {
                    acts.extend(i.on.take());
                    done = true;
                }
            }
        });
        ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, id));
        self.fresh = false;
        done
    }
}

/// Follows the pointer while something is dragged.
pub fn ghost(ctx: &egui::Context, text: &str) {
    let Some(at) = ctx.pointer_latest_pos() else { return };
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("ghost")));
    let g = elided(&p, text, bold(14.0), ON_LAMP, 420.0);
    let size = g.size() + vec2(18.0, 10.0);
    let screen = ctx.content_rect();
    let min = pos2((at.x + 14.0).min(screen.right() - size.x - 4.0), (at.y + 16.0).min(screen.bottom() - size.y - 4.0));
    p.rect_filled(Rect::from_min_size(min, size), 5.0, LAMP);
    p.galley(min + vec2(9.0, 5.0), g, ON_LAMP);
}

pub fn top_round(r: u8) -> CornerRadius {
    CornerRadius { nw: r, ne: r, sw: 0, se: 0 }
}
pub fn centered(p: &Painter, at: Pos2, text: &str, color: Color32) {
    p.text(at, Align2::CENTER_CENTER, text, ui(14.5), color);
}
