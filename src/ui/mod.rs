//! The window: what is open, and what happens when something is clicked, dragged or finished.

mod ai_bar;
mod clip;
mod dialogs;
#[cfg(feature = "drive")]
pub mod drive;
mod file_lists;
mod hosts;
mod kit;
mod panes;
mod terminal;
pub mod theme;

use crate::bus::{Bus, Msg, Shared};
use crate::edit::{Edit, EditState};
use crate::files::Fs;
use crate::layout::{Node, PaneId, Side};
use crate::local::{LocalShell, Shell};
use crate::ssh::{Ask, Link, State};
use crate::store::{Book, Data, Host, Id as HostId, KnownHosts, SavedTab, SavedWindow, Spot};
use crate::term::{Size, Terminal};
use crate::transfer::Queue;
use crate::vault::Vault;
use dialogs::Dialog;
use egui::{Color32, Id, Key, Modifiers, Pos2, Rect, Ui, pos2};
use file_lists::FileList;
use kit::{Do, Icon, Item, Look, Menu};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const TOP: f32 = 42.0;
const STATUS: f32 = 28.0;

pub enum Body {
    Ssh(Arc<Link>),
    Local(Option<LocalShell>),
}

pub struct Pane {
    pub term: Arc<Mutex<Terminal>>,
    pub body: Body,
    spot: Spot,
    /// Tells apart terminals on the same host, for tmux.
    slot: u32,
    cwd: Option<String>,
    /// The file list that follows this terminal.
    files: Option<FileList>,
    /// Typed once connected.
    first: Option<Vec<u8>>,
    view: terminal::View,
}

impl Pane {
    pub fn send(&self, bytes: Vec<u8>) {
        match &self.body {
            Body::Ssh(l) => l.send(bytes),
            Body::Local(Some(s)) => s.send(bytes),
            Body::Local(None) => {}
        }
    }
    fn resize(&self, s: Size) {
        if self.term.lock().resize(s) {
            match &self.body {
                Body::Ssh(l) => l.resized(),
                Body::Local(Some(sh)) => sh.resize(s),
                Body::Local(None) => {}
            }
        }
    }
    pub fn link(&self) -> Option<&Arc<Link>> {
        match &self.body {
            Body::Ssh(l) => Some(l),
            Body::Local(_) => None,
        }
    }
    fn fs(&self) -> Fs {
        self.link().map_or(Fs::Pc, |l| Fs::Server(l.clone()))
    }
}

pub struct Tab {
    pub tree: Node,
    pub focus: PaneId,
}

enum Drag {
    Hosts(Vec<HostId>),
    Folder(HostId),
    Shell(String),
    Pane(PaneId),
    Tab(usize),
    Files { fs: Fs, paths: Vec<String> },
    /// Files held over the window from Explorer.
    Explorer,
}

/// Where a drag would land if let go now.
#[derive(Clone, Debug, PartialEq)]
enum Drop {
    Host { folder: Option<HostId>, before: Option<HostId> },
    Folder { target: HostId, after: bool },
    Pane(PaneId, Side),
    Tab(usize),
    Files { list: u64, dir: String },
}

struct Status {
    text: String,
    link: Option<(String, Option<Do>)>,
    until: Instant,
}

pub struct App {
    // Fields drop in this order: connections before the runtime they run on.
    pub panes: HashMap<PaneId, Pane>,
    pins: Vec<FileList>,
    queue: Queue,
    /// When each copy was finished, to tidy it away a little later.
    finished: HashMap<u64, Instant>,
    edits: Vec<Arc<Edit>>,
    shared: Arc<Shared>,
    rx: mpsc::Receiver<Msg>,
    pub book: Book,
    vault: Vault,
    pub tabs: Vec<Tab>,
    pub cur: usize,
    next: u64,
    shells: Vec<Shell>,
    type_all: bool,

    hosts: hosts::Panel,
    ai: ai_bar::AiBar,
    dialogs: VecDeque<Dialog>,
    /// The dialog on screen, to notice when a new one appears.
    dialog_shown: u64,
    /// What had the keyboard before a dialog opened.
    before_dialog: Option<Id>,
    /// What gets the keyboard once no menu or dialog is in the way.
    keys_to: Option<Id>,
    menu: Option<Menu>,
    drag: Option<Drag>,
    drop: Option<Drop>,
    status: Option<Status>,
    /// Files copied with Ctrl+C.
    clip: Option<(Fs, Vec<String>)>,
    /// Secrets typed but not in the vault yet, by host.
    unsaved: HashMap<HostId, Zeroizing<String>>,
    /// Passwords to save once the login they were typed for has worked.
    remember: HashMap<PaneId, (HostId, Zeroizing<String>)>,
    /// Logins waiting for the vault to be unlocked.
    locked: Vec<Ask>,
    asked_clash: HashSet<PathBuf>,
    acts: Vec<Do>,
    dirty: bool,
    quitting: bool,
    ctx: egui::Context,
    runtime: Option<tokio::runtime::Runtime>,
}

impl App {
    pub fn new(ctx: &egui::Context, data: Data) -> App {
        theme::apply(ctx);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("starting background work");
        let wake = ctx.clone();
        let (bus, rx) = Bus::new(move || wake.request_repaint());
        let (mut book, w1) = data.load::<Book>("portside.json");
        let new_salt = book.settings.copy_salt == 0;
        if new_salt {
            let mut b = [0u8; 8];
            getrandom::fill(&mut b).expect("Windows gives no random numbers");
            book.settings.copy_salt = u64::from_le_bytes(b);
        }
        let (known, w2) = data.load::<KnownHosts>("known_hosts.json");
        let (session, w3) = data.load::<SavedWindow>("session.json");
        let shared = Arc::new(Shared { rt: runtime.handle().clone(), bus, data: data.clone(), known: Mutex::new(known), salt: book.settings.copy_salt });
        let mut app = App {
            panes: HashMap::new(),
            pins: vec![],
            queue: Queue::new(shared.clone()),
            finished: HashMap::new(),
            edits: vec![],
            shared: shared.clone(),
            rx,
            book,
            vault: Vault::new(data),
            tabs: vec![],
            cur: 0,
            next: 1,
            shells: vec![],
            type_all: false,
            hosts: Default::default(),
            ai: Default::default(),
            dialogs: VecDeque::new(),
            dialog_shown: 0,
            before_dialog: None,
            keys_to: None,
            menu: None,
            drag: None,
            drop: None,
            status: None,
            clip: None,
            unsaved: HashMap::new(),
            remember: HashMap::new(),
            locked: vec![],
            asked_clash: HashSet::new(),
            acts: vec![],
            dirty: new_salt,
            quitting: false,
            ctx: ctx.clone(),
            runtime: Some(runtime),
        };
        for w in [w1, w2, w3].into_iter().flatten() {
            app.dialogs.push_back(Dialog::notice("A settings file was damaged", &w));
        }
        // Asking WSL takes a moment.
        std::thread::spawn(move || {
            shared.bus.send(Msg::Shells(crate::local::shells()));
        });
        app.reopen(session);
        app
    }

    pub fn later(&mut self, f: impl FnOnce(&mut App) + 'static) {
        self.acts.push(Box::new(f));
    }
    fn new_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    pub fn say(&mut self, text: impl Into<String>) {
        self.status = Some(Status { text: text.into(), link: None, until: Instant::now() + Duration::from_secs(6) });
    }
    fn say_with(&mut self, text: impl Into<String>, link: &str, f: impl FnOnce(&mut App) + 'static) {
        let link = Some((link.to_owned(), Some(Box::new(f) as Do)));
        self.status = Some(Status { text: text.into(), link, until: Instant::now() + Duration::from_secs(15) });
    }
    /// Runs something slow away from the window, then `done` with its result.
    fn background<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let bus = self.shared.bus.clone();
        self.shared.rt.spawn(async move {
            let r = work.await;
            bus.send(Msg::Run(Box::new(move |a| done(a, r))));
        });
    }
    /// Like `background`, for the file dialogs of Windows, which need a thread to themselves.
    fn picker<T: Send + 'static>(&self, pick: impl FnOnce() -> Option<T> + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
        let bus = self.shared.bus.clone();
        std::thread::spawn(move || {
            if let Some(r) = pick() {
                bus.send(Msg::Run(Box::new(move |a| done(a, r))));
            }
        });
    }

    // ---- What is open

    fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.cur)
    }
    /// The terminal last clicked in the current tab.
    pub fn live(&self) -> Option<PaneId> {
        self.tab().map(|t| t.focus)
    }
    fn host_of(&self, id: PaneId) -> Option<Host> {
        let p = self.panes.get(&id)?;
        match &p.spot {
            Spot::Host(h) => self.book.host(*h).cloned().or_else(|| p.link().map(|l| l.host.clone())),
            Spot::Quick(h) => Some(h.clone()),
            Spot::Local(_) => None,
        }
    }
    pub fn pane_name(&self, id: PaneId) -> String {
        match (self.host_of(id), self.panes.get(&id).map(|p| &p.spot)) {
            (Some(h), _) => h.name,
            (_, Some(Spot::Local(n))) => n.clone(),
            _ => String::new(),
        }
    }
    fn pane_color(&self, id: PaneId) -> Color32 {
        self.host_of(id).map_or(theme::SKY, |h| theme::host(h.color))
    }
    fn fs_look(&self, fs: &Fs) -> (String, Color32) {
        match fs {
            Fs::Pc => ("This PC".into(), theme::SKY),
            Fs::Server(l) => {
                let h = self.book.host(l.host.id).unwrap_or(&l.host);
                (h.name.clone(), theme::host(h.color))
            }
        }
    }

    fn make_pane(&mut self, spot: Spot, dir: Option<String>) -> PaneId {
        let id = self.new_id();
        let term = Arc::new(Mutex::new(Terminal::new(Size { cols: 100, rows: 30 })));
        let mut first = None;
        let mut slot = 1;
        let body = match &spot {
            Spot::Local(name) => Body::Local(self.start_shell(id, name, dir, term.clone())),
            Spot::Host(_) | Spot::Quick(_) => {
                let host = match &spot {
                    Spot::Host(h) => self.book.host(*h).cloned().unwrap_or_default(),
                    Spot::Quick(h) => h.clone(),
                    Spot::Local(_) => unreachable!(),
                };
                let used: Vec<u32> = self.panes.values().filter(|p| p.link().is_some_and(|l| l.host.name == host.name)).map(|p| p.slot).collect();
                slot = (1..).find(|s| !used.contains(s)).unwrap();
                match dir {
                    Some(d) if crate::rpath::plain(&d) => first = Some(format!(" cd -- {}\r", crate::rpath::quote(&d)).into_bytes()),
                    Some(_) => self.say("This folder's name has unusual characters, so the terminal starts in your home folder."),
                    None => {}
                }
                Body::Ssh(Link::open(self.shared.clone(), id, host, slot, term.clone()))
            }
        };
        let pane = Pane { term, body, spot, slot, cwd: None, files: None, first, view: Default::default() };
        self.panes.insert(id, pane);
        id
    }

    fn start_shell(&self, id: PaneId, name: &str, dir: Option<String>, term: Arc<Mutex<Terminal>>) -> Option<LocalShell> {
        let shell = self.shells.iter().find(|s| s.name == name).cloned().or_else(|| crate::local::builtin(name));
        let (bus, end) = (self.shared.bus.clone(), self.shared.bus.clone());
        let (seen, t) = (Mutex::new(None), term.clone());
        let changed = move |copy: Option<String>| {
            if let Some(c) = copy {
                bus.send(Msg::Copy(id, c));
            }
            // Anything shown in a terminal can claim a folder. Looking at one on another computer would
            // send it the user's Windows login, so only this PC's drives are followed.
            let dir = t.lock().announced.clone().filter(|d| crate::files::on_a_drive(d));
            let mut seen = seen.lock();
            if let Some(d) = dir.filter(|d| seen.as_ref() != Some(d)) {
                *seen = Some(d.clone());
                bus.send(Msg::Cwd(id, d));
            }
            bus.wake();
        };
        let cwd = dir.map(|d| crate::files::to_windows(&d));
        let r = match shell {
            Some(s) => LocalShell::open(&s, cwd.as_deref(), term.clone(), changed, move || end.send(Msg::Closed(id))),
            None => Err(anyhow::anyhow!("{name} is not installed on this PC.")),
        };
        r.map_err(|e| term.lock().note(&format!("{name} could not be started: {e}"))).ok()
    }

    pub fn open(&mut self, spot: Spot) {
        self.open_at(spot, None);
    }
    fn open_at(&mut self, spot: Spot, dir: Option<String>) {
        let id = self.make_pane(spot, dir);
        self.tabs.push(Tab { tree: Node::Leaf(id), focus: id });
        self.cur = self.tabs.len() - 1;
        self.type_all = false;
        self.focus_terminal();
        self.save_session();
    }
    pub fn open_beside(&mut self, spot: Spot, target: PaneId, side: Side) {
        let side = if side == Side::Middle { Side::Right } else { side };
        let id = self.make_pane(spot, None);
        if let Some(t) = self.tabs.iter_mut().find(|t| t.tree.contains(target)) {
            t.tree.insert(target, side, id);
            t.focus = id;
        }
        self.focus_terminal();
        self.save_session();
    }
    /// A second terminal in the same place as this one.
    pub fn split(&mut self, id: PaneId, side: Side) {
        if let Some(p) = self.panes.get(&id) {
            self.open_beside(p.spot.clone(), id, side);
        }
    }

    pub fn close_pane(&mut self, id: PaneId) {
        if let Some(i) = self.tabs.iter().position(|t| t.tree.contains(id)) {
            let t = &mut self.tabs[i];
            match t.tree.clone().remove(id) {
                Some(rest) => {
                    if t.focus == id {
                        t.focus = rest.leaves()[0];
                    }
                    t.tree = rest;
                    self.type_all &= t.tree.leaves().len() > 1;
                }
                None => {
                    self.tabs.remove(i);
                    if self.cur > i || self.cur >= self.tabs.len() {
                        self.cur = self.cur.saturating_sub(1);
                    }
                }
            }
        }
        self.remember.remove(&id);
        if let Some(Pane { body: Body::Ssh(link), files, .. }) = self.panes.remove(&id) {
            drop(files);
            // A pinned list, a copy or an edit may still be using the connection.
            link.close_terminal();
        }
        self.focus_terminal();
        self.save_session();
    }
    fn close_tab(&mut self, i: usize) {
        for id in self.tabs.get(i).map(|t| t.tree.leaves()).unwrap_or_default() {
            self.close_pane(id);
        }
    }

    pub fn focus_pane(&mut self, id: PaneId) {
        if let Some(i) = self.tabs.iter().position(|t| t.tree.contains(id)) {
            self.cur = i;
            self.tabs[i].focus = id;
        }
        self.focus_terminal();
    }
    fn give_keys(&mut self, id: Id) {
        self.keys_to = Some(id);
        self.before_dialog = None;
        self.ctx.request_repaint();
    }
    fn focus_terminal(&mut self) {
        self.before_dialog = None;
        if let Some(id) = self.live() {
            self.ctx.memory_mut(|m| m.request_focus(terminal::key_id(id)));
        }
    }

    fn save_session(&mut self) {
        let tabs = self.tabs.iter().map(|t| {
            let spots = t.tree.leaves().into_iter().filter_map(|id| Some((id, self.panes.get(&id)?.spot.clone()))).collect();
            SavedTab { tree: t.tree.clone(), spots, focus: t.focus }
        });
        let w = SavedWindow { tabs: tabs.collect(), current: self.cur };
        if let Err(e) = self.shared.data.save("session.json", &w) {
            self.say(format!("Your open tabs could not be saved: {e:#}"));
        }
    }
    fn reopen(&mut self, s: SavedWindow) {
        fn rename(n: &Node, ids: &HashMap<PaneId, PaneId>) -> Option<Node> {
            match n {
                Node::Leaf(i) => ids.get(i).map(|i| Node::Leaf(*i)),
                Node::Split { dir, ratio, a, b } => match (rename(a, ids), rename(b, ids)) {
                    (Some(a), Some(b)) => Some(Node::Split { dir: *dir, ratio: *ratio, a: Box::new(a), b: Box::new(b) }),
                    (a, b) => a.or(b),
                },
            }
        }
        for t in s.tabs {
            let mut ids = HashMap::new();
            for old in t.tree.leaves() {
                match t.spots.get(&old) {
                    Some(Spot::Host(h)) if self.book.host(*h).is_none() => {}
                    Some(s) => {
                        ids.insert(old, self.make_pane(s.clone(), None));
                    }
                    None => {}
                }
            }
            if let Some(tree) = rename(&t.tree, &ids) {
                let focus = ids.get(&t.focus).copied().unwrap_or(tree.leaves()[0]);
                self.tabs.push(Tab { tree, focus });
            }
        }
        self.cur = s.current.min(self.tabs.len().saturating_sub(1));
        self.focus_terminal();
    }

    // ---- What happened in the background

    fn receive(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Run(f) => f(self),
                Msg::Ready(id) => self.ready(id),
                Msg::Closed(id) => {
                    self.remember.remove(&id);
                    if matches!(self.panes.get(&id), Some(Pane { body: Body::Local(_), .. })) {
                        self.close_pane(id);
                    }
                }
                Msg::Ask(a) => self.answer(a),
                Msg::Cwd(id, dir) => {
                    if let Some(p) = self.panes.get_mut(&id) {
                        p.cwd = Some(dir.clone());
                        if let Some(l) = p.files.as_ref().filter(|l| l.path != dir) {
                            let l = l.id;
                            self.go(l, Some(dir));
                        }
                    }
                }
                Msg::Copy(id, t) => self.copy_from_program(id, t),
                Msg::Shells(s) => self.shells = s,
                Msg::Listed { list, turn, path, result } => self.listed(list, turn, path, result),
                Msg::Did { list, result } => self.did(list, result),
                Msg::Changed { place, dir } => self.refresh_where(&place, &dir),
                Msg::Notice(t) => self.say(t),
            }
        }
        let clash = self.edits.iter().find(|e| e.state() == EditState::Clash && !self.asked_clash.contains(&e.local)).cloned();
        if let Some(e) = clash {
            self.asked_clash.insert(e.local.clone());
            self.dialogs.push_back(Dialog::edit_clash(e));
        }
        self.asked_clash.retain(|p| self.edits.iter().any(|e| e.local == *p && e.state() == EditState::Clash));
        self.edits.retain(|e| e.state() != EditState::Ended);
    }

    fn ready(&mut self, id: PaneId) {
        if let Some(p) = self.panes.get_mut(&id)
            && let Some(b) = p.first.take()
        {
            p.send(b);
        }
        if let Some((host, secret)) = self.remember.remove(&id) {
            self.keep_secret(host, secret);
        }
        let waiting: Vec<u64> = self.lists().filter(|l| l.fs.link().is_some_and(|k| k.pane == id) && !l.loaded).map(|l| l.id).collect();
        for l in waiting {
            self.refresh(l);
        }
    }

    /// Answers a login question from the vault when possible, or shows it.
    fn answer(&mut self, a: Ask) {
        if a.kind.takes_saved(a.host.auth) {
            if let Some(s) = self.unsaved.get(&a.host.id).cloned().or_else(|| self.vault.get(&a.host.secret_key()).filter(|_| a.host.has_secret)) {
                let _ = a.reply.send(vec![s]);
                return;
            }
            if a.host.has_secret && !self.vault.unlocked() && self.vault.exists() {
                self.locked.push(a);
                self.need_vault("Your saved passwords are locked.");
                return;
            }
        }
        self.dialogs.push_back(Dialog::ask(a, &self.book));
    }

    /// Shows the unlock dialog, or the one that creates the vault, unless it is already open.
    fn need_vault(&mut self, why: &str) {
        if !self.dialogs.iter().any(|d| d.is_vault()) {
            self.dialogs.push_front(Dialog::vault(!self.vault.exists(), why));
        }
    }
    /// The vault was opened, or the user said no.
    fn vault_done(&mut self) {
        let open = self.vault.unlocked();
        if open {
            let ids: HashSet<String> = self.book.hosts.iter().map(Host::secret_key).collect();
            let _ = self.vault.retain(|k| !k.starts_with("host:") || ids.contains(k));
            for (id, s) in std::mem::take(&mut self.unsaved) {
                self.keep_secret(id, s);
            }
        } else if !self.unsaved.is_empty() {
            self.unsaved.clear();
            self.say("The password was not saved.");
        }
        for a in std::mem::take(&mut self.locked) {
            match self.vault.get(&a.host.secret_key()) {
                Some(s) => drop(a.reply.send(vec![s])),
                None => self.dialogs.push_back(Dialog::ask(a, &self.book)),
            }
        }
        self.ai_vault_done(open);
    }
    fn keep_secret(&mut self, id: HostId, secret: Zeroizing<String>) {
        if !self.vault.unlocked() {
            self.unsaved.insert(id, secret);
            return self.need_vault("Saved passwords are kept encrypted on this PC.");
        }
        let Some(h) = self.book.host_mut(id) else { return };
        match self.vault.set(&h.secret_key(), &secret) {
            Ok(()) => {
                h.has_secret = true;
                self.dirty = true;
            }
            Err(e) => self.say(format!("The password could not be saved: {e:#}")),
        }
    }
    fn forget_secret(&mut self, id: HostId) {
        self.unsaved.remove(&id);
        if let Some(h) = self.book.host_mut(id) {
            h.has_secret = false;
            let _ = self.vault.remove(&h.secret_key());
        }
    }

    /// A program may set the clipboard only from the terminal in use, and never silently: otherwise
    /// any server could swap what the user is about to paste somewhere else.
    fn copy_from_program(&mut self, id: PaneId, t: String) {
        let used = self.tabs.get(self.cur).is_some_and(|t| t.focus == id) && self.ctx.input(|i| i.focused);
        if used && t.len() <= 1 << 20 {
            self.set_clipboard(t);
            self.say(format!("{} put text on your clipboard", self.pane_name(id)));
        }
    }
    fn set_clipboard(&mut self, t: String) {
        if let Err(e) = clip::set_text(t) {
            self.say(format!("Windows did not take the copied text: {e}"));
        }
    }
    fn clipboard(&self) -> String {
        clip::text()
    }

    // ---- Drawing

    fn shortcuts(&mut self, ui: &Ui) {
        if !self.dialogs.is_empty() || self.menu.is_some() {
            return;
        }
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let hit = |m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        if hit(ctrl_shift, Key::Tab) && !self.tabs.is_empty() {
            self.cur = (self.cur + self.tabs.len() - 1) % self.tabs.len();
            self.focus_terminal();
        } else if hit(Modifiers::CTRL, Key::Tab) && !self.tabs.is_empty() {
            self.cur = (self.cur + 1) % self.tabs.len();
            self.focus_terminal();
        }
        if hit(ctrl_shift, Key::T) {
            self.open(Spot::Local("PowerShell".into()));
        }
        if hit(ctrl_shift, Key::H) {
            self.book.settings.left_on = true;
            self.give_keys(hosts::find_id());
        }
        if hit(ctrl_shift, Key::I) {
            self.toggle_ai();
        }
        let step = if hit(Modifiers::CTRL, Key::Plus) || hit(Modifiers::CTRL, Key::Equals) {
            1.0
        } else if hit(Modifiers::CTRL, Key::Minus) {
            -1.0
        } else {
            0.0
        };
        self.zoom(step);
        if hit(Modifiers::CTRL, Key::Num0) {
            self.zoom(14.0 - self.book.settings.font);
        }
        let Some(live) = self.live() else { return };
        if hit(ctrl_shift, Key::F) {
            self.open_search(live);
        }
        if hit(ctrl_shift, Key::W) {
            self.later(move |a| a.close_pane(live));
        }
        if hit(ctrl_shift, Key::D) {
            self.later(move |a| a.split(live, Side::Right));
        }
        if hit(ctrl_shift, Key::E) {
            self.later(move |a| a.split(live, Side::Bottom));
        }
    }
    fn zoom(&mut self, by: f32) {
        if by != 0.0 {
            self.book.settings.font = (self.book.settings.font + by).clamp(8.0, 32.0);
            self.dirty = true;
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        let all = ui.max_rect();
        ui.painter().rect_filled(all, 0.0, theme::PANEL);
        let s = &self.book.settings;
        let room = all.width() - 320.0;
        let left = if s.left_on { s.left.clamp(170.0, room.max(170.0)) } else { 0.0 };
        let right = if s.right_on { s.right.clamp(200.0, (room - left).max(200.0)) } else { 0.0 };
        let mid = Rect::from_min_max(pos2(all.left(), all.top() + TOP), pos2(all.right(), all.bottom() - STATUS));
        let centre = Rect::from_min_max(pos2(mid.left() + left, mid.top()), pos2(mid.right() - right, mid.bottom()));

        self.top_bar(ui, Rect::from_min_max(all.min, pos2(all.right(), mid.top())));
        if left > 0.0 {
            self.hosts_panel(ui, Rect::from_min_max(mid.min, pos2(centre.left(), mid.bottom())));
        }
        if right > 0.0 {
            self.files_panel(ui, Rect::from_min_max(pos2(centre.right(), mid.top()), mid.max));
        }
        let bar = self.ai_height(ui, centre.width());
        self.centre(ui, Rect::from_min_max(centre.min, pos2(centre.right(), centre.bottom() - bar)));
        if bar > 0.0 {
            self.ai_bar(ui, Rect::from_min_max(pos2(centre.left(), centre.bottom() - bar), centre.max));
        }
        self.status_bar(ui, Rect::from_min_max(pos2(all.left(), mid.bottom()), all.max));
        self.side_edges(ui, mid, centre);
    }

    fn side_edges(&mut self, ui: &mut Ui, mid: Rect, centre: Rect) {
        for left in [true, false] {
            let x = if left { centre.left() } else { centre.right() };
            let hit = Rect::from_x_y_ranges(x - 4.5..=x + 4.5, mid.y_range());
            let shown = Rect::from_x_y_ranges(x - 1.5..=x + 1.5, mid.y_range());
            let (at, _) = kit::divider(ui, hit, shown, Id::unique(("side", left)), true, "");
            let Some(p) = at else { continue };
            let s = &mut self.book.settings;
            let w = if left { p.x - mid.left() } else { mid.right() - p.x };
            let (on, size, least) = if left { (&mut s.left_on, &mut s.left, 170.0) } else { (&mut s.right_on, &mut s.right, 200.0) };
            *on = w > least * 0.6;
            if *on {
                *size = w.clamp(least, (mid.width() * 0.6).max(least));
            }
            self.dirty = true;
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, r: Rect) {
        let y = r.center().y - 1.0;
        let text = match self.live().and_then(|id| Some((id, self.panes.get(&id)?))) {
            None => String::new(),
            Some((_, Pane { body: Body::Local(_), spot: Spot::Local(n), .. })) => format!("{n} on this PC"),
            Some((id, p)) => {
                let h = self.host_of(id).unwrap_or_default();
                match p.link().map(|l| l.state()) {
                    Some(State::Ready) if h.keepalive > 0 => format!("Connected to {}, keepalive every {} s", h.login(), h.keepalive),
                    Some(State::Ready) => format!("Connected to {}, keepalive off", h.login()),
                    Some(State::Connecting) => format!("Connecting to {}", h.login()),
                    Some(State::Lost { .. }) => format!("Connection to {} lost, reconnecting", h.login()),
                    _ => format!("Not connected to {}", h.login()),
                }
            }
        };
        let end = kit::label(ui.painter(), r.left() + 13.0, y, r.width() * 0.5, &text, theme::ui(13.5), theme::MUTED);
        if self.status.as_ref().is_some_and(|s| s.until < Instant::now()) {
            self.status = None;
        }
        let Some(s) = &mut self.status else { return };
        ui.ctx().request_repaint_after(s.until.saturating_duration_since(Instant::now()) + Duration::from_millis(20));
        let mut x = r.right() - 13.0;
        let mut run = None;
        if let Some((name, act)) = &mut s.link {
            let w = ui.painter().layout_no_wrap(name.clone(), theme::bold(13.5), theme::LAMP).size().x;
            x -= w;
            if kit::link(ui, x, y, Id::unique("status link"), name, theme::bold(13.5)).0.clicked() {
                run = act.take();
            }
            x -= 12.0;
        }
        kit::label_right(ui.painter(), x, y, x - end - 20.0, &s.text, theme::ui(13.5), theme::TEXT);
        if let Some(f) = run {
            self.status = None;
            self.acts.push(f);
        }
    }

    fn top_bar(&mut self, ui: &mut Ui, r: Rect) {
        let mid = r.center().y;
        let square = |x: f32| Rect::from_center_size(pos2(x, mid), egui::vec2(32.0, 30.0));
        let on = self.book.settings.left_on;
        if kit::icon_button(ui, square(r.left() + 23.0), Id::unique("side l"), Icon::PanelLeft, "Show or hide hosts", if on { theme::MUTED } else { theme::LINE }, true) {
            self.book.settings.left_on = !on;
            self.dirty = true;
        }
        let on = self.book.settings.right_on;
        if kit::icon_button(ui, square(r.right() - 23.0), Id::unique("side r"), Icon::PanelRight, "Show or hide files", if on { theme::MUTED } else { theme::LINE }, true) {
            self.book.settings.right_on = !on;
            self.dirty = true;
        }
        let mut x = r.right() - 44.0;
        for (name, active) in [("Ask AI", self.ai.open), ("Type into all", self.type_all)] {
            let w = kit::button_width(ui, name);
            x -= w;
            let look = if active { Look::Main } else { Look::Quiet };
            let b = kit::button(ui, Rect::from_center_size(pos2(x + w / 2.0, mid), egui::vec2(w, 30.0)), Id::unique(name), name, look);
            x -= 4.0;
            if b.clicked() && name == "Ask AI" {
                self.toggle_ai();
            } else if b.clicked() {
                self.type_all = !self.type_all;
                if self.type_all && self.tab().is_none_or(|t| t.tree.leaves().len() < 2) {
                    self.type_all = false;
                    self.say("Split this tab first. Then your typing can go to every terminal in it.");
                }
                self.focus_terminal();
            }
        }
        self.tab_strip(ui, Rect::from_min_max(pos2(r.left() + 44.0, r.top()), pos2(x - 8.0, r.bottom())));
    }

    fn tab_strip(&mut self, ui: &mut Ui, r: Rect) {
        let p = ui.painter().clone();
        let names: Vec<String> = self
            .tabs
            .iter()
            .map(|t| {
                let mut v: Vec<String> = vec![];
                for n in t.tree.leaves().into_iter().map(|i| self.pane_name(i)) {
                    if !v.contains(&n) {
                        v.push(n);
                    }
                }
                v.join(", ")
            })
            .collect();
        let want: Vec<f32> = names.iter().map(|n| (p.layout_no_wrap(n.clone(), theme::bold(15.0), theme::TEXT).size().x + 58.0).min(240.0)).collect();
        let room = r.width() - 38.0;
        let squeeze = (room / want.iter().sum::<f32>().max(1.0)).min(1.0);
        let mut x = r.left();
        for (i, name) in names.iter().enumerate() {
            let w = want[i] * squeeze;
            let t = Rect::from_min_size(pos2(x, r.top()), egui::vec2(w, r.height()));
            x += w;
            let id = Id::unique(("tab", self.tabs[i].tree.leaves()[0]));
            let resp = ui.interact(t, id, egui::Sense::CLICK | egui::Sense::DRAG);
            let (cur, color) = (i == self.cur, self.pane_color(self.tabs[i].focus));
            if cur {
                p.rect_filled(t, 0.0, theme::BASE);
                p.rect_filled(Rect::from_min_size(t.min, egui::vec2(w, 3.0)), 0.0, color);
            } else if resp.hovered() {
                p.rect_filled(t, 0.0, kit::HOVER);
            }
            p.circle_filled(pos2(t.left() + 18.0, t.center().y), 4.5, color);
            let close = (cur || resp.contains_pointer()) && w > 60.0;
            let space = w - 30.0 - if close { 28.0 } else { 8.0 };
            let (font, c) = if cur { (theme::bold(15.0), theme::TEXT) } else { (theme::ui(15.0), theme::MUTED) };
            kit::label(&p, t.left() + 30.0, t.center().y, space, name, font, c);
            let hit = Rect::from_center_size(pos2(t.right() - 16.0, t.center().y), egui::vec2(22.0, 22.0));
            if close && kit::icon_button(ui, hit, id.with("x"), Icon::Close, "Close tab", theme::MUTED, true) || resp.middle_clicked() {
                self.later(move |a| a.close_tab(i));
            }
            if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                self.cur = i;
                self.focus_terminal();
            }
            if resp.drag_started() {
                self.drag = Some(Drag::Tab(i));
            }
            if matches!(self.drag, Some(Drag::Tab(_)))
                && let Some(at) = ui.ctx().pointer_latest_pos().filter(|at| t.x_range().contains(at.x))
            {
                let to = if at.x < t.center().x { i } else { i + 1 };
                self.drop = Some(Drop::Tab(to));
                let lx = if to == i { t.left() } else { t.right() };
                p.vline(lx, t.y_range().shrink(6.0), egui::Stroke::new(2.0, theme::LAMP));
            }
            if resp.secondary_clicked() {
                let (at, live) = (ui.ctx().pointer_latest_pos().unwrap_or(t.center()), self.tabs[i].focus);
                self.menu = Some(Menu::new(
                    at,
                    vec![
                        Item::new("Split right", move |a| a.split(live, Side::Right)).hint("Ctrl+Shift+D"),
                        Item::new("Split down", move |a| a.split(live, Side::Bottom)).hint("Ctrl+Shift+E"),
                        Item::new("Close tab", move |a| a.close_tab(i)).line(),
                        Item::new("Close other tabs", move |a| (0..a.tabs.len()).rev().filter(|j| *j != i).collect::<Vec<_>>().into_iter().for_each(|j| a.close_tab(j)))
                            .only_if(self.tabs.len() > 1),
                    ],
                ));
            }
        }
        let plus = Rect::from_center_size(pos2(x + 20.0, r.center().y), egui::vec2(28.0, 28.0));
        if kit::icon_button(ui, plus, Id::unique("add tab"), Icon::Plus, "Open a terminal on this PC", theme::MUTED, true) {
            let items = self.shells.iter().map(|s| {
                let n = s.name.clone();
                Item::new(n.clone(), move |a| a.open(Spot::Local(n))).color(theme::SKY)
            });
            self.menu = Some(Menu::new(plus.left_bottom(), items.collect()));
        }
    }

    // ---- Dragging

    fn finish_drag(&mut self, ctx: &egui::Context) {
        if self.drag.is_none() {
            return;
        }
        if matches!(self.drag, Some(Drag::Explorer)) {
            return; // Windows says when those are dropped.
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.drag = None;
            return;
        }
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        if ctx.input(|i| i.pointer.primary_down()) {
            let text = self.drag_text();
            kit::ghost(ctx, &text);
            return;
        }
        let (Some(drag), Some(drop)) = (self.drag.take(), self.drop.take()) else { return };
        match (drag, drop) {
            (Drag::Hosts(ids), Drop::Host { folder, before }) => self.move_hosts(ids, folder, before),
            (Drag::Hosts(ids), Drop::Pane(p, side)) => {
                self.hosts.picked.clear();
                ids.into_iter().for_each(|h| self.open_beside(Spot::Host(h), p, side));
            }
            (Drag::Shell(n), Drop::Pane(p, side)) => self.open_beside(Spot::Local(n), p, side),
            (Drag::Folder(f), Drop::Folder { target, after }) => {
                self.undoable("Folder moved.");
                self.book.move_folder(f, target, after);
            }
            (Drag::Pane(id), Drop::Pane(target, side)) => {
                if let Some(t) = self.tabs.get_mut(self.cur) {
                    t.tree.move_to(id, target, side);
                }
                self.save_session();
            }
            (Drag::Tab(from), Drop::Tab(to)) => {
                let to = if to > from { to - 1 } else { to };
                let t = self.tabs.remove(from);
                self.tabs.insert(to.min(self.tabs.len()), t);
                self.cur = to.min(self.tabs.len() - 1);
                self.save_session();
            }
            (Drag::Files { fs, paths }, Drop::Files { list, dir }) => {
                if let Some(to) = self.list(list).map(|l| l.fs.clone()) {
                    self.copy_files(fs, paths, to, dir);
                }
            }
            _ => {}
        }
    }
    fn drag_text(&self) -> String {
        let to = match &self.drop {
            Some(Drop::Files { list, dir }) => self.list(*list).map(|l| format!(", copy to {}:{}", self.fs_look(&l.fs).0, l.shown_path(dir))),
            Some(Drop::Pane(_, Side::Middle)) if matches!(self.drag, Some(Drag::Pane(_))) => Some(", swap places".into()),
            _ => None,
        };
        let what = match &self.drag {
            Some(Drag::Hosts(v)) if v.len() > 1 => format!("{} hosts", v.len()),
            Some(Drag::Hosts(v)) => v.first().and_then(|h| self.book.host(*h)).map(|h| h.name.clone()).unwrap_or_default(),
            Some(Drag::Folder(f)) => self.book.folder(*f).map(|f| f.name.clone()).unwrap_or_default(),
            Some(Drag::Shell(n)) => n.clone(),
            Some(Drag::Pane(p)) => self.pane_name(*p),
            Some(Drag::Tab(i)) => self.tabs.get(*i).map(|t| self.pane_name(t.focus)).unwrap_or_default(),
            Some(Drag::Files { paths, .. }) if paths.len() > 1 => format!("{} items", paths.len()),
            Some(Drag::Files { paths, .. }) => paths.first().map(|p| crate::rpath::name(p).to_owned()).unwrap_or_default(),
            _ => String::new(),
        };
        what + &to.unwrap_or_default()
    }

    /// Files held over or dropped on the window by Explorer.
    fn explorer(&mut self, ctx: &egui::Context) {
        let (over, dropped) = ctx.input(|i| {
            let files = i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect::<Vec<_>>();
            (!i.raw.hovered_files.is_empty(), files)
        });
        if over {
            self.drag = Some(Drag::Explorer);
            ctx.request_repaint_after(Duration::from_millis(30)); // Windows doesn't say when the pointer moves.
        }
        if !dropped.is_empty() {
            self.drag = None;
            match self.drop.take() {
                Some(Drop::Files { list, dir }) => {
                    let paths = dropped.iter().map(|p| crate::files::from_windows(&p.to_string_lossy())).collect();
                    if let Some(to) = self.list(list).map(|l| l.fs.clone()) {
                        self.copy_files(Fs::Pc, paths, to, dir);
                    }
                }
                _ => self.say("Drop files on a file list on the right to copy them there."),
            }
        } else if !over && matches!(self.drag, Some(Drag::Explorer)) {
            self.drag = None;
        }
    }
    /// The pointer, also while Explorer is dragging files over the window.
    fn pointer(&self, ctx: &egui::Context) -> Option<Pos2> {
        if matches!(self.drag, Some(Drag::Explorer)) {
            #[cfg(windows)]
            {
                let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
                // SAFETY: the pointer is to a valid POINT for the length of the call.
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) };
                let inner = ctx.input(|i| i.viewport().inner_rect)?;
                let k = ctx.pixels_per_point();
                return Some(pos2(p.x as f32 / k - inner.left(), p.y as f32 / k - inner.top()));
            }
        }
        ctx.pointer_latest_pos()
    }

    fn undoable(&mut self, text: &str) {
        let before = self.book.snapshot();
        self.dirty = true;
        self.say_with(text, "Undo", move |a| {
            a.book.restore(before);
            a.dirty = true;
        });
    }

    fn finish(&mut self, ctx: &egui::Context) {
        while !self.acts.is_empty() {
            for f in std::mem::take(&mut self.acts) {
                f(self);
            }
        }
        if let Some(id) = self.keys_to
            && self.dialogs.is_empty()
            && self.menu.is_none()
        {
            if ctx.memory(|m| m.top_modal_layer().is_none()) {
                ctx.memory_mut(|m| m.request_focus(id));
                self.keys_to = None;
            }
            ctx.request_repaint();
        }
        // Something should always have the keyboard, and it is usually the terminal.
        else if self.dialogs.is_empty() && ctx.memory(|m| m.focused().is_none()) {
            self.focus_terminal();
        }
        // Remembered for the next start. The size before maximizing is the one worth keeping.
        ctx.input(|i| {
            let (v, s) = (i.viewport(), &mut self.book.settings);
            if v.minimized != Some(true) && let Some(r) = v.inner_rect {
                s.maximized = v.maximized == Some(true);
                if !s.maximized {
                    s.window = [r.width(), r.height()];
                }
            }
        });
        if self.dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.dirty = false;
            if let Err(e) = self.shared.data.save("portside.json", &self.book) {
                self.say(format!("Your changes could not be saved: {e:#}"));
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            let edits = self.edits.iter().any(|e| matches!(e.state(), EditState::Uploading | EditState::Clash));
            if self.queue.busy() || edits {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.dialogs.push_front(Dialog::confirm(
                    "Files are still being copied",
                    "Closing now stops the copies. Files that are only partly copied are not kept.",
                    vec![("Close anyway", Look::Danger, Box::new(|a: &mut App| {
                        a.quitting = true;
                        a.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }))],
                ));
            }
        }
    }
}

impl eframe::App for App {
    /// Turns Ctrl+C, X and V into clipboard events for text fields only. Terminals and lists
    /// get the plain key presses.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some(id) = ctx.memory(|m| m.focused()) else { return };
        if egui::TextEdit::load_state(ctx, id).is_none() {
            return;
        }
        let mut more = vec![];
        for e in &raw.events {
            let egui::Event::Key { key, pressed: true, modifiers: m, .. } = e else { continue };
            let plain = m.ctrl && !m.shift && !m.alt;
            match key {
                Key::C | Key::Insert if plain => more.push(egui::Event::Copy),
                Key::X if plain => more.push(egui::Event::Cut),
                Key::V if plain => more.push(egui::Event::Paste(self.clipboard().replace("\r\n", "\n"))),
                Key::Insert if m.shift => more.push(egui::Event::Paste(self.clipboard().replace("\r\n", "\n"))),
                _ => {}
            }
        }
        raw.events.extend(more);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive();
        self.explorer(&ctx);
        if self.drag.is_some() && !matches!(self.drag, Some(Drag::Explorer)) || self.drag.is_none() {
            self.drop = None;
        }
        self.shortcuts(ui);
        self.draw(ui);
        self.finish_drag(&ctx);
        self.show_dialog(&ctx);
        if let Some(mut m) = self.menu.take() {
            let mut acts = vec![];
            if !m.show(&ctx, &mut acts) {
                self.menu = self.menu.take().or(Some(m));
            }
            self.acts.extend(acts);
        }
        self.finish(&ctx);
        if !self.acts.is_empty() || self.menu.as_ref().is_some_and(|m| m.fresh) {
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_session();
        let _ = self.shared.data.save("portside.json", &self.book);
        self.queue.jobs.iter().for_each(|j| j.cancel());
        self.edits.iter().for_each(|e| e.clean());
        self.pins.clear();
        self.panes.clear();
        // Long enough to say goodbye to the servers and remove half-copied files.
        if let Some(rt) = self.runtime.take() {
            let until = Instant::now() + Duration::from_millis(if self.queue.busy() { 1500 } else { 150 });
            while Instant::now() < until && (self.queue.busy() || until - Instant::now() > Duration::from_millis(50)) {
                std::thread::sleep(Duration::from_millis(20));
            }
            rt.shutdown_background();
        }
    }
}
