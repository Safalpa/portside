//! A robot that uses the real window: it clicks, types, drags and takes pictures.
//! Only built with the `drive` feature.

use super::{App, clip};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2, pos2};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

type Look = Box<dyn FnOnce(&mut App) + Send>;

#[derive(Default)]
struct State {
    /// One batch is given to each frame.
    batches: VecDeque<Vec<Event>>,
    looks: Vec<Look>,
    /// Every piece of text on screen, back to front.
    texts: Vec<(String, Rect)>,
    frames: u64,
    mods: Modifiers,
    /// Close the app and start it again on the same data.
    restart: bool,
}

pub struct Driver {
    app: App,
    state: Arc<Mutex<State>>,
}

pub struct Robot {
    ctx: egui::Context,
    state: Arc<Mutex<State>>,
    shots: PathBuf,
    pub at: Pos2,
    pub passed: usize,
    pub failed: Vec<String>,
}

impl Driver {
    pub fn new(app: App, shots: &Path) -> (Driver, Robot) {
        let state = Arc::new(Mutex::new(State::default()));
        let robot = Robot { ctx: app.ctx.clone(), state: state.clone(), shots: shots.to_owned(), at: Pos2::ZERO, passed: 0, failed: vec![] };
        (Driver { app, state }, robot)
    }
}

impl eframe::App for Driver {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let mut s = self.state.lock();
        // The person at the PC may be moving the mouse; only the robot counts here.
        raw.events = s.batches.pop_front().unwrap_or_default();
        raw.focused = true;
        for e in &raw.events {
            if let Event::ModifiersChanged(m) = e {
                s.mods = *m;
            }
        }
        let more = !s.batches.is_empty();
        drop(s);
        if more {
            ctx.request_repaint();
        }
        self.app.raw_input_hook(ctx, raw);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.state.lock().restart) {
            let data = self.app.shared.data.clone();
            self.app.on_exit(None);
            self.app = App::new(ui.ctx(), data);
        }
        eframe::App::ui(&mut self.app, ui, frame);
        let looks = std::mem::take(&mut self.state.lock().looks);
        looks.into_iter().for_each(|f| f(&mut self.app));
        let ctx = ui.ctx().clone();
        let mut texts = vec![];
        let layers: Vec<_> = ctx.memory(|m| m.layer_ids().collect());
        ctx.graphics(|g| {
            for l in layers {
                for e in g.get(l).into_iter().flat_map(|p| p.all_entries()) {
                    collect(&e.shape, e.clip_rect, &mut texts);
                }
            }
        });
        let mut s = self.state.lock();
        s.texts = texts;
        s.frames += 1;
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

fn collect(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
    match s {
        egui::Shape::Text(t) => {
            let r = t.galley.rect.translate(t.pos.to_vec2());
            if clip.intersects(r) && !t.galley.text().trim().is_empty() {
                out.push((t.galley.text().to_owned(), r.intersect(clip)));
            }
        }
        egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, clip, out)),
        _ => {}
    }
}

impl App {
    /// Local copies of the files being edited.
    pub fn edited(&self) -> Vec<PathBuf> {
        self.edits.iter().map(|e| e.local.clone()).collect()
    }
    /// The folder the app believes this terminal is in.
    pub fn folder_of(&self, p: crate::layout::PaneId) -> Option<String> {
        self.panes[&p].cwd.clone()
    }
    pub fn data_folder(&self) -> PathBuf {
        self.shared.data.0.clone()
    }
    pub fn last_job(&self) -> u64 {
        self.queue.jobs.last().map_or(0, |j| j.id)
    }
    /// The lists on the right, in order: id, folder and server.
    pub fn lists_now(&mut self) -> Vec<(u64, String, String)> {
        let ids = self.shown_lists();
        ids.into_iter().filter_map(|i| self.list(i)).map(|l| (l.id, l.path.clone(), self.fs_look(&l.fs).0)).collect()
    }
}

impl Robot {
    // ---- Doing things
    pub fn restart(&self) {
        self.state.lock().restart = true;
        self.wait(300);
    }
    pub fn resize(&self, w: f32, h: f32) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w, h)));
        self.wait(400);
    }
    /// Opens the folder menu of the host form.
    pub fn press_folders(&mut self) {
        let id = self.app(|a| a.dialogs.front().map(|d| egui::Id::unique(("dialog", d.id)).with("folders")));
        self.press(id.unwrap_or(egui::Id::NULL));
    }
    pub fn double(&mut self, t: &str) {
        let p = self.find(t);
        self.double_at(p);
    }
    /// Presses a button that has no text, by its id.
    pub fn press(&mut self, id: egui::Id) {
        let p = self.place(id).center();
        self.click_at(p);
    }
    pub fn place(&self, id: egui::Id) -> Rect {
        self.ctx.read_response(id).map(|r| r.rect).unwrap_or_else(|| {
            eprintln!("  no such button");
            Rect::from_min_size(pos2(-50.0, -50.0), Vec2::ZERO)
        })
    }
    fn batch(&self, e: Vec<Event>) {
        self.state.lock().batches.push_back(e);
        self.ctx.request_repaint();
    }
    /// Waits until everything asked for has happened and been drawn.
    pub fn settle(&self) {
        let end = Instant::now() + Duration::from_secs(5);
        while !self.state.lock().batches.is_empty() && Instant::now() < end {
            self.ctx.request_repaint();
            std::thread::sleep(Duration::from_millis(3));
        }
        let from = self.state.lock().frames;
        while self.state.lock().frames < from + 3 && Instant::now() < end {
            self.ctx.request_repaint();
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    pub fn wait(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
        self.settle();
    }
    pub fn mods(&self) -> Modifiers {
        self.state.lock().mods
    }
    pub fn hold(&self, m: Modifiers) {
        self.batch(vec![Event::ModifiersChanged(m)]);
        self.settle();
    }
    pub fn goto(&mut self, p: Pos2) {
        self.at = p;
        self.batch(vec![Event::PointerMoved(p)]);
        self.settle();
    }
    fn button(&self, button: PointerButton, pressed: bool) {
        self.batch(vec![Event::PointerButton { pos: self.at, button, pressed, modifiers: self.mods() }]);
    }
    pub fn click_at(&mut self, p: Pos2) {
        // Far enough apart not to count as a double click.
        std::thread::sleep(Duration::from_millis(320));
        self.goto(p);
        self.button(PointerButton::Primary, true);
        self.button(PointerButton::Primary, false);
        self.settle();
    }
    pub fn double_at(&mut self, p: Pos2) {
        self.click_at(p);
        self.button(PointerButton::Primary, true);
        self.button(PointerButton::Primary, false);
        self.settle();
    }
    pub fn right_at(&mut self, p: Pos2) {
        self.goto(p);
        self.button(PointerButton::Secondary, true);
        self.button(PointerButton::Secondary, false);
        self.settle();
    }
    /// Presses at one place and moves to another, without letting go.
    pub fn carry(&mut self, from: Pos2, to: Pos2) {
        std::thread::sleep(Duration::from_millis(320));
        self.goto(from);
        self.button(PointerButton::Primary, true);
        for i in 1..=8 {
            self.at = from + (to - from) * (i as f32 / 8.0);
            self.batch(vec![Event::PointerMoved(self.at)]);
        }
        self.settle();
    }
    pub fn let_go(&mut self) {
        self.button(PointerButton::Primary, false);
        self.settle();
    }
    pub fn drag(&mut self, from: Pos2, to: Pos2) {
        self.carry(from, to);
        self.let_go();
    }
    pub fn key(&self, key: Key, m: Modifiers) {
        let e = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: m };
        self.batch(vec![Event::ModifiersChanged(m), e(true)]);
        self.batch(vec![e(false), Event::ModifiersChanged(Modifiers::NONE)]);
        self.settle();
    }
    pub fn text(&self, t: &str) {
        for c in t.chars() {
            self.batch(vec![Event::Text(c.to_string())]);
        }
        self.settle();
    }
    pub fn line(&self, t: &str) {
        self.text(t);
        self.key(Key::Enter, Modifiers::NONE);
    }
    pub fn wheel(&self, lines: f32) {
        self.batch(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, lines),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: self.mods(),
        }]);
        self.settle();
    }
    pub fn clipboard(&self) -> String {
        clip::text()
    }
    pub fn set_clipboard(&self, t: &str) {
        let _ = clip::set_text(t.into());
    }
    pub fn set_clipboard_files(&self, v: Vec<PathBuf>) {
        let _ = clip::set_files(v);
    }

    // ---- Looking
    pub fn app<T: Send + 'static>(&self, f: impl FnOnce(&mut App) -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        self.state.lock().looks.push(Box::new(move |a| _ = tx.send(f(a))));
        self.ctx.request_repaint();
        rx.recv_timeout(Duration::from_secs(10)).expect("the window stopped")
    }
    pub fn all(&self, t: &str) -> Vec<Rect> {
        self.state.lock().texts.iter().filter(|x| x.0 == t).map(|x| x.1).collect()
    }
    pub fn sees(&self, t: &str) -> bool {
        self.state.lock().texts.iter().any(|x| x.0.contains(t))
    }
    pub fn texts(&self) -> Vec<String> {
        self.state.lock().texts.iter().map(|x| x.0.clone()).collect()
    }
    /// Where this exact text is; the topmost when there are several.
    pub fn find(&self, t: &str) -> Pos2 {
        self.seek(t, usize::MAX)
    }
    pub fn seek(&self, t: &str, n: usize) -> Pos2 {
        let v = self.all(t);
        match v.get(n.min(v.len().wrapping_sub(1))) {
            Some(r) => r.center(),
            None => {
                eprintln!("  can't find {t:?}");
                pos2(-50.0, -50.0)
            }
        }
    }
    /// Where this text is within a part of the window.
    pub fn within(&self, t: &str, area: Rect) -> Pos2 {
        match self.all(t).into_iter().rfind(|r| area.contains(r.center())) {
            Some(r) => r.center(),
            None => {
                eprintln!("  can't find {t:?} there");
                pos2(-50.0, -50.0)
            }
        }
    }
    pub fn sees_within(&self, t: &str, area: Rect) -> bool {
        self.all(t).into_iter().any(|r| area.contains(r.center()))
    }
    pub fn click(&mut self, t: &str) {
        let p = self.find(t);
        self.click_at(p);
    }
    pub fn right(&mut self, t: &str) {
        let p = self.find(t);
        self.right_at(p);
    }
    pub fn until(&self, what: &str, f: impl Fn(&Robot) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            self.settle();
            if f(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        eprintln!("  waited in vain: {what}");
        false
    }
    pub fn until_sees(&self, t: &str) -> bool {
        self.until(t, |r| r.sees(t))
    }
    pub fn check(&mut self, what: &str, ok: bool) {
        println!("{} {what}", if ok { "PASS" } else { "FAIL" });
        if ok {
            self.passed += 1;
        } else {
            self.failed.push(what.to_owned());
            let name = format!("fail-{}", self.failed.len());
            self.shot(&name);
        }
    }
    pub fn shot(&self, name: &str) {
        self.settle();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let shot = egui::ScreenshotCallback::new(move |i: Arc<egui::ColorImage>| _ = tx.lock().send(i));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(shot));
        self.ctx.request_repaint();
        let end = Instant::now() + Duration::from_secs(5);
        let img = loop {
            self.ctx.request_repaint();
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(i) => break i,
                Err(_) if Instant::now() < end => {}
                Err(_) => return eprintln!("  no picture for {name}"),
            }
        };
        let f = std::fs::File::create(self.shots.join(format!("{name}.png"))).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), img.resolution()[0] as u32, img.resolution()[1] as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_compression(png::Compression::Fast);
        let rgb: Vec<u8> = img.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]).collect();
        e.write_header().unwrap().write_image_data(&rgb).unwrap();
    }
    pub fn close(&self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        self.ctx.request_repaint();
    }
}
