//! Draws one terminal and passes on typing, pasting and the mouse.

use super::kit::{self, Field, Icon};
use super::theme::{self, *};
use super::{App, dialogs::Dialog};
use crate::keys::{self, Mouse};
use crate::layout::{PaneId, Side as Edge};
use crate::term::{Size, Terminal};
use alacritty_terminal::index::Side;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::{TermMode, cell::Flags, color::Colors};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Event, Id, Key, Modifiers, MouseWheelUnit, Painter, PointerButton, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use std::time::{Duration, Instant};

const PAD: egui::Vec2 = vec2(12.0, 8.0);

#[derive(Default)]
pub struct View {
    pub find: Option<String>,
    selecting: bool,
    presses: Option<(Instant, (usize, usize), u8)>,
    /// The button held in a program that watches the mouse.
    held: Option<u8>,
    last: (usize, usize),
    wheel: f32,
}

pub fn key_id(p: PaneId) -> Id {
    Id::unique(("terminal", p))
}
fn find_id(p: PaneId) -> Id {
    Id::unique(("find", p))
}

/// Where cells sit on screen.
struct Grid {
    at: Pos2,
    w: f32,
    h: f32,
    ppp: f32,
}
impl Grid {
    /// Edges fall on whole pixels, so neighbouring blocks and lines meet without gaps.
    fn cell(&self, row: i32, col: usize, span: usize) -> Rect {
        let snap = |v: f32| (v * self.ppp).round() / self.ppp;
        let x = |c: usize| snap(self.at.x + c as f32 * self.w);
        let y = |r: i32| snap(self.at.y + r as f32 * self.h);
        Rect::from_min_max(pos2(x(col), y(row)), pos2(x(col + span), y(row + 1)))
    }
    fn hit(&self, p: Pos2, s: Size) -> (usize, usize, Side) {
        let x = ((p.x - self.at.x) / self.w).max(0.0);
        let row = ((p.y - self.at.y) / self.h).max(0.0) as usize;
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        let col = x as usize;
        (row.min(s.rows - 1), col.min(s.cols - 1), if col >= s.cols { Side::Right } else { side })
    }
}

impl App {
    pub fn open_search(&mut self, id: PaneId) {
        if let Some(p) = self.panes.get_mut(&id) {
            let q = p.term.lock().selected().filter(|s| !s.contains('\n')).unwrap_or_default();
            p.view.find.get_or_insert(q);
            self.give_keys(find_id(id));
        }
    }
    fn close_search(&mut self, id: PaneId) {
        if let Some(p) = self.panes.get_mut(&id) {
            p.view.find = None;
            p.term.lock().search("");
        }
        self.focus_pane(id);
    }

    /// Sends typing to this terminal, or to every one in the tab when that is on.
    fn type_in(&mut self, id: PaneId, bytes: impl Fn(TermMode) -> Option<Vec<u8>>) {
        for t in self.targets(id) {
            let Some(p) = self.panes.get(&t) else { continue };
            let mut term = p.term.lock();
            if let Some(b) = bytes(term.mode()) {
                term.scroll_to_bottom();
                term.clear_selection();
                drop(term);
                p.send(b);
            }
        }
    }
    fn targets(&self, id: PaneId) -> Vec<PaneId> {
        match self.tabs.iter().find(|t| t.tree.contains(id)) {
            Some(t) if self.type_all => t.tree.leaves(),
            _ => vec![id],
        }
    }
    pub fn put_at_prompt(&mut self, id: PaneId, text: String) {
        self.type_in(id, move |m| Some(keys::paste(&text, m)));
        self.focus_pane(id);
    }

    /// Pastes, but asks first when several lines could run by themselves.
    pub fn paste(&mut self, id: PaneId) {
        // A lone carriage return is Enter too, so it counts as a line.
        let text = self.clipboard().replace("\r\n", "\n").replace('\r', "\n");
        let text = if text.trim_end_matches('\n').contains('\n') { text } else { text.trim_end_matches('\n').to_owned() };
        if text.is_empty() {
            return;
        }
        // An editor that knows a paste from typing won't run the lines. Asking only about the full
        // screen isn't enough: tmux uses it too, with an ordinary shell inside.
        let safe = TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE;
        let editor = self.targets(id).iter().all(|t| self.panes.get(t).is_some_and(|p| p.term.lock().mode().contains(safe)));
        if !text.contains('\n') || editor {
            return self.type_in(id, |m| Some(keys::paste(&text, m)));
        }
        let into = match self.targets(id).len() {
            1 => self.pane_name(id),
            n => format!("{n} terminals"),
        };
        self.dialogs.push_back(Dialog::paste(text, into, id));
    }
    pub fn paste_now(&mut self, id: PaneId, text: &str) {
        self.type_in(id, |m| Some(keys::paste(text, m)));
        self.focus_pane(id);
    }

    pub fn terminal(&mut self, ui: &mut Ui, id: PaneId, rect: Rect, live: bool) {
        let font = mono(self.book.settings.font);
        let g = {
            let p = ui.painter();
            let wide = p.layout_no_wrap("M".repeat(64), font.clone(), TEXT).size().x / 64.0;
            Grid { at: rect.min + PAD, w: wide, h: (font.size * 1.4).round(), ppp: ui.ctx().pixels_per_point() }
        };
        let size = Size {
            cols: (((rect.width() - 2.0 * PAD.x) / g.w) as usize).max(2),
            rows: (((rect.height() - PAD.y - 3.0) / g.h) as usize).max(1),
        };
        let Some(pane) = self.panes.get(&id) else { return };
        pane.resize(size);

        let key = key_id(id);
        let r = ui.interact(rect, key, Sense::CLICK | Sense::DRAG | Sense::FOCUSABLE);
        let r = r.on_hover_cursor(egui::CursorIcon::Text);
        if live && self.dialogs.is_empty() && ui.memory(|m| m.has_focus(key)) {
            kit::hold_keys(ui, key);
            self.keyboard(ui, id);
        }
        self.mouse(ui, id, rect, &g, size, r.contains_pointer());

        let Some(pane) = self.panes.get(&id) else { return };
        let term = pane.term.clone();
        let mut term = term.lock();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, DEEP);
        let focus = live && ui.memory(|m| m.has_focus(key));
        let cursor = draw(&painter, &g, &mut term, &font, focus);
        if focus && let Some(c) = cursor {
            // Lets Windows show Chinese, Japanese and Korean input beside the cursor.
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Terminal,
                    rect,
                    cursor_rect: c,
                    should_interrupt_composition: false,
                })
            });
        }
        let (above, history) = term.scroll_state();
        if history > 0 && !term.mode().contains(TermMode::ALT_SCREEN) {
            let (off, all) = ((history - above) as f32 * g.h, (history + size.rows) as f32 * g.h);
            let view = Rect::from_min_size(rect.min, vec2(rect.width(), size.rows as f32 * g.h));
            if let Some(o) = kit::thumb(ui, view, key.with("scroll"), off, all) {
                term.scroll_to(history - (o / g.h).round() as usize);
            }
        }
        drop(term);
        if self.panes[&id].view.find.is_some() {
            self.search_bar(ui, id, rect);
        }
    }

    fn keyboard(&mut self, ui: &Ui, id: PaneId) {
        let events = ui.input(|i| i.events.clone());
        let ctrl_shift = |m: &Modifiers| m.ctrl && m.shift && !m.alt;
        for e in events {
            match e {
                Event::Key { key, pressed: true, modifiers: m, .. } => {
                    let term = self.panes[&id].term.clone();
                    let full = term.lock().mode().contains(TermMode::ALT_SCREEN);
                    match key {
                        Key::V if ctrl_shift(&m) => self.paste(id),
                        Key::V if m.ctrl && !m.alt && !full => self.paste(id),
                        Key::Insert if m.shift => self.paste(id),
                        Key::C if ctrl_shift(&m) => self.copy_selection(id, true),
                        Key::Insert if m.ctrl => self.copy_selection(id, true),
                        Key::A if ctrl_shift(&m) => term.lock().select_all(),
                        Key::PageUp if m.shift && !full => term.lock().scroll_page(true),
                        Key::PageDown if m.shift && !full => term.lock().scroll_page(false),
                        Key::Home if m.shift && !full => term.lock().scroll_to(usize::MAX >> 40),
                        Key::End if m.shift && !full => term.lock().scroll_to_bottom(),
                        Key::Enter if self.over(id) => self.connect_again(id),
                        _ => self.type_in(id, |mode| keys::encode(key, m, mode)),
                    }
                }
                Event::Text(t) => {
                    let alt = ui.input(|i| i.modifiers.alt);
                    let t = if alt { format!("\x1b{t}") } else { t };
                    self.type_in(id, |_| Some(t.clone().into_bytes()));
                }
                Event::Ime(egui::ImeEvent::Commit(t)) => self.type_in(id, |_| Some(t.clone().into_bytes())),
                _ => {}
            }
            if !self.panes.contains_key(&id) || !self.dialogs.is_empty() {
                return;
            }
        }
    }

    fn copy_selection(&mut self, id: PaneId, tell: bool) {
        let Some(t) = self.panes.get(&id).and_then(|p| p.term.lock().selected()) else { return };
        let lines = t.lines().count();
        self.set_clipboard(t.replace("\r\n", "\n").replace('\n', "\r\n"));
        if tell || lines > 1 {
            self.say(if lines > 1 { format!("{lines} lines copied") } else { "Copied".into() });
        }
    }

    fn mouse(&mut self, ui: &Ui, id: PaneId, rect: Rect, g: &Grid, size: Size, over: bool) {
        let events = ui.input(|i| i.events.clone());
        let now = Instant::now();
        let bar = rect.right() - 11.0; // The scrollbar handles its own strip.
        for e in events {
            let Some(p) = self.panes.get_mut(&id) else { return };
            let (term, v) = (p.term.clone(), &mut p.view);
            match e {
                Event::PointerButton { pos, button, pressed: true, modifiers: m } if over && rect.contains(pos) => {
                    let (row, col, side) = g.hit(pos, size);
                    let code = [PointerButton::Primary, PointerButton::Middle, PointerButton::Secondary].iter().position(|b| *b == button);
                    let mode = term.lock().mode();
                    self.focus_pane(id);
                    let p = &mut self.panes.get_mut(&id).unwrap();
                    let v = &mut p.view;
                    if !m.shift
                        && let Some(code) = code
                        && let Some(b) = keys::mouse(Mouse::Press(code as u8), col, row, m, mode)
                    {
                        (v.held, v.last) = (Some(code as u8), (row, col));
                        p.send(b);
                    } else if button == PointerButton::Primary && (pos.x < bar || term.lock().scroll_state().1 == 0) {
                        let times = match v.presses {
                            Some((t, at, n)) if now - t < Duration::from_millis(400) && at == (row, col) => n % 3 + 1,
                            _ => 1,
                        };
                        v.presses = Some((now, (row, col), times));
                        let kind = [SelectionType::Simple, SelectionType::Semantic, SelectionType::Lines][times as usize - 1];
                        let kind = if m.alt { SelectionType::Block } else { kind };
                        let mut t = term.lock();
                        if m.shift && t.term.selection.is_some() {
                            t.select_to(row, col, side);
                        } else {
                            t.select(kind, row, col, side);
                        }
                        v.selecting = true;
                    } else if button == PointerButton::Secondary {
                        self.later(move |a| a.paste(id));
                    }
                }
                Event::PointerMoved(pos) => {
                    let (row, col, side) = g.hit(pos, size);
                    if v.selecting {
                        term.lock().select_to(row, col, side);
                    } else if (over || v.held.is_some()) && v.last != (row, col) {
                        v.last = (row, col);
                        let (held, m) = (v.held, ui.input(|i| i.modifiers));
                        let mode = term.lock().mode();
                        if let Some(b) = keys::mouse(Mouse::Move(held), col, row, m, mode) {
                            p.send(b);
                        }
                    }
                }
                Event::PointerButton { pos, pressed: false, modifiers: m, .. } => {
                    if std::mem::take(&mut v.selecting) {
                        self.copy_selection(id, false);
                    } else if let Some(b) = v.held.take() {
                        let (row, col, _) = g.hit(pos, size);
                        let mode = term.lock().mode();
                        if let Some(b) = keys::mouse(Mouse::Release(b), col, row, m, mode) {
                            p.send(b);
                        }
                    }
                }
                Event::MouseWheel { unit, delta, modifiers: m, .. } if over => {
                    if m.ctrl {
                        self.zoom(delta.y.signum());
                        continue;
                    }
                    v.wheel += match unit {
                        MouseWheelUnit::Line => delta.y * 3.0,
                        MouseWheelUnit::Point => delta.y / g.h,
                        MouseWheelUnit::Page => delta.y * size.rows as f32,
                    };
                    let lines = v.wheel.trunc();
                    v.wheel -= lines;
                    let (up, n) = (lines > 0.0, lines.abs() as usize);
                    let mode = term.lock().mode();
                    if n == 0 {
                        continue;
                    }
                    if mode.intersects(TermMode::MOUSE_MODE) && !m.shift {
                        let (row, col) = v.last;
                        let what = if up { Mouse::WheelUp } else { Mouse::WheelDown };
                        // One report stands for about three lines.
                        for _ in 0..n.div_ceil(3) {
                            if let Some(b) = keys::mouse(what, col, row, m, mode) {
                                p.send(b);
                            }
                        }
                    } else if mode.contains(TermMode::ALT_SCREEN) {
                        let k = keys::encode(if up { Key::ArrowUp } else { Key::ArrowDown }, Modifiers::NONE, mode).unwrap_or_default();
                        p.send(k.repeat(n));
                    } else {
                        term.lock().scroll(lines as i32);
                    }
                }
                _ => {}
            }
        }
        // Dragging a selection past the edge keeps scrolling.
        if let Some(p) = self.panes.get(&id).filter(|p| p.view.selecting)
            && let Some(at) = ui.input(|i| i.pointer.latest_pos())
        {
            let by = if at.y < rect.top() { 1 } else if at.y > rect.bottom() { -1 } else { 0 };
            if by != 0 {
                let (row, col, side) = g.hit(at, size);
                let mut t = p.term.lock();
                t.scroll(by);
                t.select_to(row, col, side);
                ui.ctx().request_repaint_after(Duration::from_millis(30));
            }
        }
    }

    fn search_bar(&mut self, ui: &mut Ui, id: PaneId, area: Rect) {
        let w = 340.0f32.min(area.width() - 24.0);
        let r = Rect::from_min_size(pos2(area.right() - w - 14.0, area.top() + 8.0), vec2(w, 38.0));
        ui.painter().rect(r, 6.0, RAISED, Stroke::new(1.0, LINE), StrokeKind::Inside);
        ui.interact(r, key_id(id).with("search"), Sense::CLICK | Sense::DRAG);
        let Some(p) = self.panes.get_mut(&id) else { return };
        let term = p.term.clone();
        let text = p.view.find.as_mut().unwrap();
        let f = find_id(id);
        let field = Rect::from_min_size(r.min + vec2(5.0, 5.0), vec2(w - 172.0, 28.0));
        kit::field(ui, field, f, text, Field { hint: "Find in this terminal", small: true, ..Default::default() });
        ui.memory_mut(|m| m.set_focus_lock_filter(f, egui::EventFilter { tab: false, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        let q = text.clone();
        term.lock().search(&q);
        let y = r.center().y;
        let (now, all) = term.lock().search_count();
        let count = if q.is_empty() { String::new() } else if all == 0 { "None".into() } else { format!("{now} of {all}") };
        kit::label_right(ui.painter(), r.right() - 88.0, y, 76.0, &count, theme::ui(13.0), MUTED);
        let spot = |k: f32| Rect::from_center_size(pos2(r.right() - k, y), vec2(26.0, 26.0));
        let (up, down, esc) = ui.input(|i| {
            let on = i.focused && i.events.iter().any(|_| true);
            let enter = i.key_pressed(Key::Enter);
            (on && (i.key_pressed(Key::ArrowUp) || enter && !i.modifiers.shift), on && (i.key_pressed(Key::ArrowDown) || enter && i.modifiers.shift), i.key_pressed(Key::Escape))
        });
        let mine = ui.memory(|m| m.has_focus(f));
        // Enter makes a text field let go of the keyboard, so look at the last frame too.
        let had = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(f.with("had")), mine)) || mine;
        if kit::icon_button(ui, spot(70.0), f.with("up"), Icon::Prev, "Earlier match (Enter)", TEXT, true) || had && up {
            term.lock().search_step(false);
            ui.memory_mut(|m| m.request_focus(f));
        }
        if kit::icon_button(ui, spot(44.0), f.with("down"), Icon::Next, "Later match (Shift+Enter)", TEXT, true) || had && down {
            term.lock().search_step(true);
            ui.memory_mut(|m| m.request_focus(f));
        }
        if kit::icon_button(ui, spot(18.0), f.with("x"), Icon::Close, "Close (Esc)", TEXT, true) || had && esc {
            self.close_search(id);
        }
    }

    /// The menu behind the "⋯" of a terminal.
    pub fn terminal_items(&self, id: PaneId) -> Vec<kit::Item> {
        use kit::Item;
        vec![
            Item::new("Paste", move |a| a.paste(id)).hint("Right-click"),
            Item::new("Select all", move |a| {
                if let Some(p) = a.panes.get(&id) {
                    p.term.lock().select_all();
                }
                a.copy_selection(id, true);
            })
            .hint("Ctrl+Shift+A"),
            Item::new("Find", move |a| a.open_search(id)).hint("Ctrl+Shift+F"),
            Item::new("Split right", move |a| a.split(id, Edge::Right)).hint("Ctrl+Shift+D").line(),
            Item::new("Split down", move |a| a.split(id, Edge::Bottom)).hint("Ctrl+Shift+E"),
            Item::new("Close", move |a| a.close_pane(id)).hint("Ctrl+Shift+W").line(),
        ]
    }
}

fn color(c: Color, over: &Colors) -> Color32 {
    let i = match c {
        Color::Spec(c) => return Color32::from_rgb(c.r, c.g, c.b),
        Color::Indexed(i) => i as usize,
        Color::Named(n) => n as usize,
    };
    let (r, g, b) = over[i].map_or_else(|| terminal_rgb(i), |c| (c.r, c.g, c.b));
    Color32::from_rgb(r, g, b)
}

#[derive(Clone, PartialEq)]
struct Style {
    fg: Color32,
    bold: bool,
    italic: bool,
    under: bool,
    strike: bool,
}

struct Run {
    row: i32,
    col: usize,
    text: String,
    style: Style,
}

/// Paints the screen. Returns where the cursor is.
fn draw(p: &Painter, g: &Grid, term: &mut Terminal, font: &egui::FontId, focus: bool) -> Option<Rect> {
    let found = term.visible_matches();
    let size = term.size();
    let c = term.term.renderable_content();
    let shift = c.display_offset as i32;
    let base = color(Color::Named(NamedColor::Background), c.colors);
    let mut run: Option<Run> = None;
    let mut fills: Vec<(Rect, Color32)> = vec![];
    let mut texts: Vec<Shape> = vec![];
    let cursor = c.cursor;
    let cursor_row = cursor.point.line.0 + shift;
    let shown = cursor.shape != CursorShape::Hidden && cursor_row < size.rows as i32;
    let block = focus && shown && cursor.shape == CursorShape::Block;
    let mut cursor_span = 1;

    for cell in c.display_iter {
        let (row, col) = (cell.point.line.0 + shift, cell.point.column.0);
        let f = cell.flags;
        if f.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let span = if f.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
        let (mut fg, mut bg) = (color(cell.fg, c.colors), color(cell.bg, c.colors));
        if f.contains(Flags::DIM) {
            fg = kit::mix(fg, bg, 0.35);
        }
        if f.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if f.contains(Flags::HIDDEN) {
            fg = bg;
        }
        if c.selection.is_some_and(|s| s.contains(cell.point)) {
            bg = kit::mix(bg, SKY, 0.35);
        }
        if let Some((_, current)) = found.iter().find(|(m, _)| m.contains(&cell.point)) {
            (bg, fg) = if *current { (LAMP, ON_LAMP) } else { (kit::mix(base, LAMP, 0.4), TEXT) };
        }
        if cell.point == cursor.point {
            cursor_span = span;
            if block {
                (bg, fg) = (TEXT, DEEP);
            }
        }
        if bg != base {
            let r = g.cell(row, col, span);
            match fills.last_mut() {
                Some((last, b)) if *b == bg && last.top() == r.top() && (last.right() - r.left()).abs() < 0.01 => last.max.x = r.max.x,
                _ => fills.push((r, bg)),
            }
        }
        let style = Style {
            fg,
            bold: f.contains(Flags::BOLD),
            italic: f.contains(Flags::ITALIC),
            under: f.intersects(Flags::ALL_UNDERLINES) || cell.hyperlink().is_some(),
            strike: f.contains(Flags::STRIKEOUT),
        };
        let ch = if cell.c == '\t' { ' ' } else { cell.c };
        let plain = ch == ' ' && !style.under && !style.strike;
        let joins = run.as_ref().is_some_and(|r| r.row == row && r.col + r.text.len() == col && (r.style == style || (plain && !r.style.under && !r.style.strike)));
        if ch.is_ascii() && !ch.is_ascii_control() && joins {
            run.as_mut().unwrap().text.push(ch);
            continue;
        }
        finish(p, g, font, run.take(), &mut texts);
        if plain || ch.is_ascii_control() {
            continue;
        }
        if ch.is_ascii() {
            run = Some(Run { row, col, text: ch.into(), style });
        } else if !line_art(g.cell(row, col, 1), ch, fg, &mut texts) {
            let mut s = String::from(ch);
            s.extend(cell.zerowidth().into_iter().flatten());
            glyph(p, g.cell(row, col, span), font, &s, &style, &mut texts);
        }
    }
    finish(p, g, font, run, &mut texts);
    for (r, c) in fills {
        p.rect_filled(r, 0.0, c);
    }
    p.extend(texts);

    if !shown {
        return None;
    }
    let r = g.cell(cursor_row, cursor.point.column.0, cursor_span);
    match cursor.shape {
        _ if !focus => _ = p.rect_stroke(r.shrink(0.5), 0.0, Stroke::new(1.0, MUTED), StrokeKind::Inside),
        CursorShape::Beam => _ = p.rect_filled(Rect::from_min_size(r.min, vec2(2.0, r.height())), 0.0, TEXT),
        CursorShape::Underline => _ = p.rect_filled(Rect::from_min_max(pos2(r.left(), r.bottom() - 2.0), r.max), 0.0, TEXT),
        CursorShape::HollowBlock => _ = p.rect_stroke(r, 0.0, Stroke::new(1.0, TEXT), StrokeKind::Inside),
        _ => {}
    }
    Some(r)
}

fn finish(p: &Painter, g: &Grid, font: &egui::FontId, run: Option<Run>, out: &mut Vec<Shape>) {
    let Some(r) = run else { return };
    let text = if r.style.under || r.style.strike { &r.text[..] } else { r.text.trim_end() };
    let area = g.cell(r.row, r.col, text.len());
    glyph(p, area, font, text, &r.style, out);
}

fn glyph(p: &Painter, r: Rect, font: &egui::FontId, text: &str, s: &Style, out: &mut Vec<Shape>) {
    let font = if s.bold { bold_mono(font.size) } else { font.clone() };
    let format = TextFormat { font_id: font, color: s.fg, italics: s.italic, ..Default::default() };
    let mut job = LayoutJob::single_section(text.to_owned(), format);
    job.wrap.max_width = f32::INFINITY;
    let galley = p.layout_job(job);
    out.push(Shape::galley(pos2(r.left(), r.center().y - galley.size().y / 2.0), galley, s.fg));
    if s.under {
        out.push(Shape::hline(r.x_range(), r.bottom() - 2.5, Stroke::new(1.0, s.fg)));
    }
    if s.strike {
        out.push(Shape::hline(r.x_range(), r.center().y, Stroke::new(1.0, s.fg)));
    }
}

/// How heavy each arm of a line-drawing character is: up, right, down, left, from U+2500.
/// 1 is light, 2 heavy, 3 double.
const ARMS: &str = "\
0101 0202 1010 2020 ---- ---- ---- ---- ---- ---- ---- ---- 0110 0210 0120 0220 0011 0012 0021 0022 1100 1200 2100 2200 \
1001 1002 2001 2002 1110 1210 2110 1120 2120 2210 1220 2220 1011 1012 2011 1021 2021 2012 1022 2022 0111 0112 0211 0212 \
0121 0122 0221 0222 1101 1102 1201 1202 2101 2102 2201 2202 1111 1112 1211 1212 2111 1121 2121 2112 2211 1122 1221 2212 \
1222 2122 2221 2222 ---- ---- ---- ---- 0303 3030 0310 0130 0330 0013 0031 0033 1300 3100 3300 1003 3001 3003 1310 3130 \
3330 1013 3031 3033 0313 0131 0333 1303 3101 3303 1313 3131 3333 0110 0011 1001 1100 ---- ---- ---- 0001 1000 0100 0010 \
0002 2000 0200 0020 0201 1020 0102 2010 ";

/// Draws lines and blocks as shapes, because fonts leave gaps between them.
fn line_art(r: Rect, ch: char, c: Color32, out: &mut Vec<Shape>) -> bool {
    let u = ch as usize;
    let mut fill = |x0: f32, y0: f32, x1: f32, y1: f32, c: Color32| {
        let r = Rect::from_min_max(r.lerp_inside(vec2(x0, y0)), r.lerp_inside(vec2(x1, y1)));
        out.push(Shape::rect_filled(r, 0.0, c));
    };
    match u {
        0x2580 => fill(0.0, 0.0, 1.0, 0.5, c),
        0x2581..=0x2588 => fill(0.0, 1.0 - (u - 0x2580) as f32 / 8.0, 1.0, 1.0, c),
        0x2589..=0x258f => fill(0.0, 0.0, (0x2590 - u) as f32 / 8.0, 1.0, c),
        0x2590 => fill(0.5, 0.0, 1.0, 1.0, c),
        0x2591..=0x2593 => fill(0.0, 0.0, 1.0, 1.0, c.gamma_multiply((u - 0x2590) as f32 * 0.25)),
        0x2594 => fill(0.0, 0.0, 1.0, 0.125, c),
        0x2595 => fill(0.875, 0.0, 1.0, 1.0, c),
        0x2596..=0x259f => {
            // Quarters: upper left, upper right, lower left, lower right.
            let q = [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111][u - 0x2596];
            for (bit, x, y) in [(8, 0.0, 0.0), (4, 0.5, 0.0), (2, 0.0, 0.5), (1, 0.5, 0.5)] {
                if q & bit != 0 {
                    fill(x, y, x + 0.5, y + 0.5, c);
                }
            }
        }
        0x2500..=0x257f => {
            let arms = &ARMS.as_bytes()[(u - 0x2500) * 5..][..4];
            if arms[0] == b'-' {
                return false;
            }
            if (0x256d..=0x2570).contains(&u) {
                return corner(r, u, c, out);
            }
            let light = (r.width() / 8.0).round().max(1.0);
            let m = pos2((r.center().x - light / 2.0).round() + light / 2.0, (r.center().y - light / 2.0).round() + light / 2.0);
            let w = |a: u8| match a {
                b'1' => light,
                b'2' => light * 2.0,
                b'3' => light * 3.0,
                _ => 0.0,
            };
            // Each arm reaches far enough to meet the ones crossing it.
            let across = w(arms[1]).max(w(arms[3])) / 2.0;
            let along = w(arms[0]).max(w(arms[2])) / 2.0;
            let mut bar = |x0: f32, y0: f32, x1: f32, y1: f32| out.push(Shape::rect_filled(Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), 0.0, c));
            for (k, a) in arms.iter().enumerate() {
                let offs: &[f32] = match a {
                    b'0' => continue,
                    b'3' => &[-light, light],
                    _ => &[0.0],
                };
                let half = if *a == b'2' { light } else { light / 2.0 };
                for o in offs {
                    match k {
                        0 => bar(m.x + o - half, r.top(), m.x + o + half, m.y + across),
                        1 => bar(m.x - along, m.y + o - half, r.right(), m.y + o + half),
                        2 => bar(m.x + o - half, m.y - across, m.x + o + half, r.bottom()),
                        _ => bar(r.left(), m.y + o - half, m.x + along, m.y + o + half),
                    }
                }
            }
        }
        // The slanted separators many prompts use.
        0xe0b0 | 0xe0b2 => {
            let (flat, tip) = if u == 0xe0b0 { (r.left(), r.right()) } else { (r.right(), r.left()) };
            let pts = vec![pos2(flat, r.top()), pos2(tip, r.center().y), pos2(flat, r.bottom())];
            out.push(Shape::convex_polygon(pts, c, Stroke::NONE));
        }
        _ => return false,
    }
    true
}

fn corner(r: Rect, u: usize, c: Color32, out: &mut Vec<Shape>) -> bool {
    let m = r.center();
    let (down, right) = (u == 0x256d || u == 0x256e, u == 0x256d || u == 0x2570);
    let (y, x) = (if down { r.bottom() } else { r.top() }, if right { r.right() } else { r.left() });
    let k = r.width() / 2.0;
    let (cx, cy) = (m.x + if right { k } else { -k }, m.y + if down { k } else { -k });
    let mut pts = vec![pos2(m.x, y)];
    pts.extend((0..=6).map(|i| {
        let a = i as f32 / 6.0 * std::f32::consts::FRAC_PI_2;
        pos2(cx + (m.x - cx) * a.cos(), cy + (m.y - cy) * a.sin())
    }));
    pts.push(pos2(x, m.y));
    out.push(Shape::line(pts, Stroke::new((r.width() / 8.0).round().max(1.0), c)));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_drawing_table() {
        assert_eq!(ARMS.len(), 128 * 5);
        let arms = |c: char| &ARMS[(c as usize - 0x2500) * 5..][..4];
        for (c, want) in [('─', "0101"), ('┌', "0110"), ('├', "1110"), ('┡', "2210"), ('╒', "0310"), ('╬', "3333"), ('╼', "0201")] {
            assert_eq!(arms(c), want, "{c}");
        }
    }

    #[test]
    fn cells_meet_without_gaps() {
        let g = Grid { at: pos2(3.3, 4.7), w: 7.7, h: 20.0, ppp: 1.25 };
        for i in 0..50 {
            assert_eq!(g.cell(0, i, 1).right(), g.cell(0, i + 1, 1).left());
            assert_eq!(g.cell(i as i32, 0, 1).bottom(), g.cell(i as i32 + 1, 0, 1).top());
        }
    }
}
