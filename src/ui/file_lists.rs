//! The right panel: lists of files on servers and on this PC, and the copies between them.

use super::kit::{self, Field, Icon, Item, Look, Menu};
use super::theme::{self, *};
use super::{App, Drag, Drop, clip, dialogs::Dialog};
use crate::bus::Msg;
use crate::edit::{Edit, EditState};
use crate::files::{Entry, Fs, from_windows, to_windows};
use crate::rpath;
use crate::transfer::{Clash, JobState, Request};
use egui::{Id, Key, Modifiers, PointerButton, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::collections::BTreeSet;
use std::sync::Arc;

const ROW: f32 = 29.0;
const HEAD: f32 = 91.0;

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Sort {
    #[default]
    Name,
    Size,
    Newest,
}

#[derive(Clone, PartialEq)]
enum Naming {
    Rename(String),
    Folder,
    File,
}

/// What a sorted list was made from: listing, filter, order, hidden files shown.
type SortKey = (u64, String, Sort, bool);

pub struct FileList {
    pub id: u64,
    pub fs: Fs,
    pub path: String,
    home: Option<String>,
    entries: Vec<Entry>,
    /// Goes up with each listing, so `sorted` can tell when it is out of date.
    stamp: u64,
    sorted: Option<(SortKey, Arc<Vec<Entry>>)>,
    error: Option<String>,
    pub loaded: bool,
    turn: u64,
    back: Vec<String>,
    forward: Vec<String>,
    chosen: BTreeSet<String>,
    cursor: Option<String>,
    anchor: Option<String>,
    filter: String,
    sort: Sort,
    offset: f32,
    naming: Option<(Naming, String, bool)>,
    typing: Option<(String, bool)>,
    /// Selected once the next listing arrives.
    choose: Option<String>,
    weight: f32,
}

impl FileList {
    fn new(id: u64, fs: Fs) -> FileList {
        FileList {
            id,
            fs,
            path: String::new(),
            home: None,
            entries: vec![],
            stamp: 0,
            sorted: None,
            error: None,
            loaded: false,
            turn: 0,
            back: vec![],
            forward: vec![],
            chosen: BTreeSet::new(),
            cursor: None,
            anchor: None,
            filter: String::new(),
            sort: Sort::Name,
            offset: 0.0,
            naming: None,
            typing: None,
            choose: None,
            weight: 1.0,
        }
    }
    /// As the user would write it: `C:\Users` on this PC.
    pub fn shown_path(&self, p: &str) -> String {
        match &self.fs {
            Fs::Pc if p == "/" => "This PC".into(),
            Fs::Pc => to_windows(p).to_string_lossy().into_owned(),
            _ => p.to_owned(),
        }
    }
    /// What to list, in order. Worked out again only when something changed.
    fn shown(&mut self, hidden: bool) -> Arc<Vec<Entry>> {
        let now = (self.stamp, self.filter.clone(), self.sort, hidden);
        if let Some((was, v)) = &self.sorted
            && *was == now
        {
            return v.clone();
        }
        let q = self.filter.to_lowercase();
        let mut v: Vec<Entry> = self.entries.iter().filter(|e| (hidden || !e.hidden) && e.name.to_lowercase().contains(&q)).cloned().collect();
        v.sort_by(|a, b| {
            let name = || a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name));
            b.dir.cmp(&a.dir).then_with(|| match self.sort {
                Sort::Name => name(),
                Sort::Size => b.size.cmp(&a.size).then_with(name),
                Sort::Newest => b.mtime.cmp(&a.mtime).then_with(name),
            })
        });
        let v = Arc::new(v);
        self.sorted = Some((now, v.clone()));
        v
    }
    fn chosen_paths(&self) -> Vec<String> {
        self.chosen.iter().map(|n| rpath::join(&self.path, n)).collect()
    }
    pub fn key(&self) -> Id {
        Id::unique(("files", self.id))
    }
}

impl App {
    // ---- The lists

    /// The pinned lists, then the one that follows the terminal.
    pub fn lists(&self) -> impl Iterator<Item = &FileList> {
        self.pins.iter().chain(self.panes.values().filter_map(|p| p.files.as_ref()))
    }
    pub fn list(&self, id: u64) -> Option<&FileList> {
        self.lists().find(|l| l.id == id)
    }
    fn list_mut(&mut self, id: u64) -> Option<&mut FileList> {
        self.pins.iter_mut().chain(self.panes.values_mut().filter_map(|p| p.files.as_mut())).find(|l| l.id == id)
    }
    /// The lists on screen now.
    pub(super) fn shown_lists(&mut self) -> Vec<u64> {
        let mut v: Vec<u64> = self.pins.iter().map(|l| l.id).collect();
        let Some(live) = self.live() else { return v };
        let Some(p) = self.panes.get(&live) else { return v };
        let fs = p.fs();
        // A pinned list of this server already shows it.
        if self.pins.iter().any(|l| l.fs.same(&fs)) {
            return v;
        }
        if let Some(l) = &p.files {
            v.push(l.id);
        } else {
            let id = self.new_id();
            let (cwd, up) = (self.panes[&live].cwd.clone(), fs.up());
            self.panes.get_mut(&live).unwrap().files = Some(FileList::new(id, fs));
            if up {
                self.go(id, cwd);
            }
            v.push(id);
        }
        v
    }

    /// Opens a folder in a list; None is the home folder.
    pub fn go(&mut self, id: u64, path: Option<String>) {
        self.load(id, path, true);
    }
    pub fn refresh(&mut self, id: u64) {
        let Some(l) = self.list(id) else { return };
        let path = if l.path.is_empty() { l.fs.link().and_then(|k| k.cwd()) } else { Some(l.path.clone()) };
        self.load(id, path, false);
    }
    fn load(&mut self, id: u64, path: Option<String>, remember: bool) {
        let bus = self.shared.bus.clone();
        let Some(l) = self.list_mut(id) else { return };
        if remember && l.loaded && path.as_ref() != Some(&l.path) {
            l.back.push(l.path.clone());
            l.forward.clear();
        }
        l.turn += 1;
        let (fs, turn) = (l.fs.clone(), l.turn);
        self.shared.rt.spawn(async move {
            let path = match path {
                Some(p) => Ok(p),
                None => fs.home().await,
            };
            let (path, result) = match path {
                Ok(p) => (p.clone(), fs.list(&p).await),
                Err(e) => (String::new(), Err(e)),
            };
            bus.send(Msg::Listed { list: id, turn, path, result });
        });
    }
    pub fn listed(&mut self, list: u64, turn: u64, path: String, result: Result<Vec<Entry>, String>) {
        let hidden = self.book.settings.hidden_files;
        let Some(l) = self.list_mut(list).filter(|l| l.turn == turn) else { return };
        let moved = l.path != path;
        match result {
            Ok(v) => {
                (l.entries, l.error, l.loaded) = (v, None, true);
                l.stamp += 1;
                if moved {
                    l.chosen.clear();
                    (l.cursor, l.anchor, l.offset) = (None, None, 0.0);
                    l.filter.clear();
                    l.naming = None;
                }
                if !path.is_empty() {
                    l.path = path;
                }
                let names: BTreeSet<String> = l.entries.iter().map(|e| e.name.clone()).collect();
                l.chosen.retain(|n| names.contains(n));
                if let Some(n) = l.choose.take().filter(|n| names.contains(n)) {
                    l.chosen = BTreeSet::from([n.clone()]);
                    (l.cursor, l.anchor) = (Some(n.clone()), Some(n.clone()));
                    if let Some(i) = l.shown(hidden).iter().position(|e| e.name == n) {
                        kit::reveal(&mut l.offset, 240.0, ROW, i);
                    }
                }
            }
            Err(e) => {
                // A folder that can't be opened leaves the list where it was.
                if l.loaded && moved && !path.is_empty() {
                    l.back.pop();
                    let where_ = l.shown_path(&path);
                    self.say(format!("{where_}: {e}"));
                } else {
                    if !path.is_empty() {
                        l.path = path;
                    }
                    l.error = Some(e);
                    l.entries.clear();
                }
            }
        }
        let l = self.list(list).unwrap();
        if l.home.is_none() && l.fs.up() {
            let fs = l.fs.clone();
            self.background(async move { fs.home().await }, move |a, h| {
                if let (Some(l), Ok(h)) = (a.list_mut(list), h) {
                    l.home = Some(h);
                }
            });
        }
    }
    pub fn did(&mut self, list: u64, result: Result<Option<String>, String>) {
        match result {
            Ok(name) => {
                if let Some(l) = self.list_mut(list) {
                    l.choose = name;
                }
            }
            Err(e) => self.say(e),
        }
        if let Some((place, dir)) = self.list(list).map(|l| (l.fs.place(), l.path.clone())) {
            self.refresh_where(&place, &dir);
        }
    }
    pub fn refresh_where(&mut self, place: &str, dir: &str) {
        let v: Vec<u64> = self.lists().filter(|l| l.loaded && l.fs.place() == place && l.path == dir).map(|l| l.id).collect();
        v.into_iter().for_each(|l| self.refresh(l));
    }

    fn toggle_pin(&mut self, id: u64) {
        if let Some(i) = self.pins.iter().position(|l| l.id == id) {
            let l = self.pins.remove(i);
            // Goes back to following, when its terminal is the current one.
            if let Some(p) = self.live().and_then(|p| self.panes.get_mut(&p))
                && p.fs().same(&l.fs)
            {
                p.files = Some(l);
            }
        } else if let Some(p) = self.panes.values_mut().find(|p| p.files.as_ref().is_some_and(|l| l.id == id)) {
            self.pins.extend(p.files.take());
        }
    }
    fn another_list(&mut self, id: u64) {
        if !self.pins.iter().any(|l| l.id == id) {
            self.toggle_pin(id);
        }
        let Some(l) = self.list(id) else { return };
        let (fs, path) = (l.fs.clone(), l.path.clone());
        let new = self.new_id();
        self.pins.push(FileList::new(new, fs));
        self.go(new, Some(path));
    }
    pub fn show_pc_files(&mut self) {
        self.book.settings.right_on = true;
        let id = self.new_id();
        self.pins.push(FileList::new(id, Fs::Pc));
        self.go(id, None);
    }

    // ---- Work on files

    /// Copies files to a folder anywhere, asking about names already there.
    pub fn copy_files(&mut self, from: Fs, paths: Vec<String>, to: Fs, dir: String) {
        let r = Request { from, paths, to, dir, clash: Clash::Replace };
        if let Err(e) = r.check() {
            return self.say(e);
        }
        let ask = r.clone();
        self.background(async move { ask.clashes().await }, move |a, c| match c {
            Err(e) => a.say(e),
            Ok(names) if names.is_empty() => _ = a.queue.add(r),
            Ok(names) => a.ask_clash(r, names),
        });
    }
    fn ask_clash(&mut self, r: Request, names: Vec<String>) {
        let place = self.fs_look(&r.to).0;
        let title = match &names[..] {
            [one] => format!("{one} is already there"),
            many => format!("{} of these are already there", many.len()),
        };
        let mut list = names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        if names.len() > 5 {
            list += " and others";
        }
        let text = format!("{list} in {} on {place}. Folders are merged; this choice is for the files that clash.", rpath::name(&r.dir));
        let go = |clash: Clash| -> kit::Do {
            let r = Request { clash, ..r.clone() };
            Box::new(move |a: &mut App| _ = a.queue.add(r))
        };
        let v = vec![("Replace", Look::Danger, go(Clash::Replace)), ("Skip", Look::Plain, go(Clash::Skip)), ("Keep both", Look::Plain, go(Clash::KeepBoth))];
        self.dialogs.push_back(Dialog::confirm(&title, &text, v));
    }

    fn copy_chosen(&mut self, id: u64) {
        let Some(l) = self.list(id).filter(|l| !l.chosen.is_empty()) else { return };
        let (fs, paths) = (l.fs.clone(), l.chosen_paths());
        let r = if fs.is_pc() {
            // So that Explorer can paste them too.
            clip::set_files(paths.iter().map(|p| to_windows(p)).collect())
        } else {
            clip::set_text(paths.join("\n"))
        };
        if let Err(e) = r {
            self.say(format!("Windows did not take the copied files: {e}"));
        }
        let n = paths.len();
        self.say(if n == 1 { format!("{} copied. Paste it in any list.", rpath::name(&paths[0])) } else { format!("{n} items copied. Paste them in any list.") });
        self.clip = Some((fs, paths));
    }
    fn paste_files(&mut self, id: u64) {
        let Some(l) = self.list(id) else { return };
        let (to, dir) = (l.fs.clone(), l.path.clone());
        let explorer = clip::files();
        if !explorer.is_empty() {
            let paths = explorer.iter().map(|p| from_windows(&p.to_string_lossy())).collect();
            return self.copy_files(Fs::Pc, paths, to, dir);
        }
        match self.clip.clone().filter(|c| !c.0.is_pc()) {
            Some((from, paths)) => self.copy_files(from, paths, to, dir),
            None => self.say("Nothing to paste. Copy some files first."),
        }
    }

    fn download(&mut self, id: u64) {
        let Some(l) = self.list(id) else { return };
        let (fs, paths, start) = (l.fs.clone(), l.chosen_paths(), self.book.settings.download_to.clone());
        let start = if start.is_empty() { std::env::var("USERPROFILE").unwrap_or_default() + "\\Downloads" } else { start };
        self.picker(
            move || rfd::FileDialog::new().set_title("Download to").set_directory(start).pick_folder(),
            move |a, dir| {
                a.book.settings.download_to = dir.to_string_lossy().into_owned();
                a.dirty = true;
                a.copy_files(fs, paths, Fs::Pc, from_windows(&dir.to_string_lossy()));
            },
        );
    }
    fn upload(&mut self, id: u64) {
        let Some(l) = self.list(id) else { return };
        let (to, dir) = (l.fs.clone(), l.path.clone());
        self.picker(
            || rfd::FileDialog::new().set_title("Copy these files here").pick_files(),
            move |a, files| a.copy_files(Fs::Pc, files.iter().map(|p| from_windows(&p.to_string_lossy())).collect(), to, dir),
        );
    }

    fn ask_delete_files(&mut self, id: u64) {
        let Some(l) = self.list(id).filter(|l| !l.chosen.is_empty()) else { return };
        let (fs, paths, place) = (l.fs.clone(), l.chosen_paths(), self.fs_look(&l.fs).0);
        let folder = l.entries.iter().any(|e| e.dir && !e.link && l.chosen.contains(&e.name));
        let what = if paths.len() == 1 { rpath::name(&paths[0]).to_owned() } else { format!("{} items", paths.len()) };
        let text = format!("{} from {place} for good. There is no way to undo this.", if folder { "This removes everything inside, too," } else { "This removes it" });
        let text = if paths.len() > 1 && !folder { text.replace("removes it", "removes them") } else { text };
        let bus = self.shared.bus.clone();
        let rt = self.shared.rt.clone();
        self.dialogs.push_back(Dialog::confirm(
            &format!("Delete {what}?"),
            &text,
            vec![("Delete", Look::Danger, Box::new(move |a: &mut App| {
                a.say(format!("Deleting {what}"));
                rt.spawn(async move {
                    let mut result = Ok(None);
                    for p in &paths {
                        if let Err(e) = fs.delete(p).await {
                            result = Err(format!("{} was not deleted: {e}", rpath::name(p)));
                            break;
                        }
                    }
                    let ok = result.is_ok();
                    bus.send(Msg::Did { list: id, result });
                    if ok {
                        bus.send(Msg::Notice(format!("{what} deleted")));
                    }
                });
            }))],
        ));
    }

    fn start_naming(&mut self, id: u64, what: Naming) {
        if let Some(l) = self.list_mut(id) {
            let text = match &what {
                Naming::Rename(n) => n.clone(),
                Naming::Folder => "New folder".into(),
                Naming::File => "new-file.txt".into(),
            };
            l.naming = Some((what, text, true));
        }
    }
    fn finish_naming(&mut self, id: u64) {
        let Some(l) = self.list_mut(id) else { return };
        let Some((what, name, _)) = l.naming.take() else { return };
        let name = name.trim().to_owned();
        if matches!(&what, Naming::Rename(old) if *old == name) || name.is_empty() {
            return;
        }
        let (fs, dir) = (l.fs.clone(), l.path.clone());
        if let Err(e) = rpath::valid_name(&name) {
            return self.say(e);
        }
        let bus = self.shared.bus.clone();
        self.shared.rt.spawn(async move {
            let to = rpath::join(&dir, &name);
            let r = match what {
                Naming::Folder => fs.make_dir(&to).await,
                Naming::File => fs.make_file(&to).await,
                Naming::Rename(old) => fs.rename(&rpath::join(&dir, &old), &to).await,
            };
            bus.send(Msg::Did { list: id, result: r.map(|_| Some(name)) });
        });
    }

    /// Opens a folder, or edits a file.
    fn open_entry(&mut self, id: u64, e: &Entry) {
        let Some(l) = self.list(id) else { return };
        let path = rpath::join(&l.path, &e.name);
        if e.dir {
            return self.go(id, Some(path));
        }
        self.edit_file(l.fs.clone(), path);
    }
    fn edit_file(&mut self, fs: Fs, path: String) {
        let editor = self.book.settings.editor.clone();
        if fs.is_pc() {
            if let Err(e) = crate::edit::launch(&editor, &to_windows(&path)) {
                self.say(format!("{e:#}"));
            }
            return;
        }
        let same = |e: &&Arc<Edit>| e.remote == path && e.fs.same(&fs) && !matches!(e.state(), EditState::Failed(_));
        if let Some(e) = self.edits.iter().find(same) {
            let _ = crate::edit::launch(&editor, &e.local);
            return self.say(format!("{} is already open. Save it in your editor to upload it.", e.name()));
        }
        self.say(format!("Opening {}. It is uploaded each time you save.", rpath::name(&path)));
        self.edits.push(Edit::open(self.shared.clone(), fs, path, editor));
    }
    fn editor_menu(&mut self) {
        let at = self.ctx.pointer_latest_pos().unwrap_or(pos2(200.0, 200.0));
        let now = self.book.settings.editor.clone();
        let all = crate::edit::editors();
        let mut items: Vec<Item> = all
            .iter()
            .enumerate()
            .map(|(i, (n, p))| {
                let p = p.to_string_lossy().into_owned();
                let on = p == now || now.is_empty() && i == 0;
                Item::new(n.clone(), move |a| {
                    a.book.settings.editor = p;
                    a.dirty = true;
                })
                .tick(on)
            })
            .collect();
        let other = !now.is_empty() && !all.iter().any(|e| e.1.to_string_lossy() == now);
        if other {
            items.push(Item::new(rpath::name(&from_windows(&now)).to_owned(), |_| {}).tick(true));
        }
        items.push(
            Item::new("Another program", |a| {
                a.picker(
                    || rfd::FileDialog::new().set_title("Choose an editor").add_filter("Programs", &["exe"]).pick_file(),
                    |a, p| {
                        a.book.settings.editor = p.to_string_lossy().into_owned();
                        a.dirty = true;
                    },
                );
            })
            .line(),
        );
        self.menu = Some(Menu::new(at, items));
    }

    fn terminal_here(&mut self, id: u64, dir: String) {
        let Some(l) = self.list(id) else { return };
        match &l.fs {
            Fs::Pc => self.open_at(crate::store::Spot::Local("PowerShell".into()), Some(dir)),
            Fs::Server(k) => {
                let spot = if self.book.host(k.host.id).is_some() { crate::store::Spot::Host(k.host.id) } else { crate::store::Spot::Quick(k.host.clone()) };
                self.open_at(spot, Some(dir));
            }
        }
    }

    // ---- Drawing

    pub fn files_panel(&mut self, ui: &mut Ui, r: Rect) {
        let ids = self.shown_lists();
        self.tidy_copies(ui);
        let foot = self.copies_height();
        let area = Rect::from_min_max(pos2(r.left() + 7.0, r.top() + 10.0), pos2(r.right() - 9.0, r.bottom() - foot - 6.0));
        self.copies(ui, Rect::from_min_max(pos2(area.left(), r.bottom() - foot), pos2(area.right(), r.bottom())));
        if ids.is_empty() {
            let c = area.center();
            kit::centered(ui.painter(), pos2(c.x, c.y - 26.0), "Files appear here when", MUTED);
            kit::centered(ui.painter(), pos2(c.x, c.y - 6.0), "you open a terminal.", MUTED);
            let w = ui.painter().layout_no_wrap("Show files on this PC".into(), theme::ui(14.5), LAMP).size().x;
            if kit::link(ui, c.x - w / 2.0, c.y + 24.0, Id::unique("pc files"), "Show files on this PC", theme::ui(14.5)).0.clicked() {
                self.later(|a| a.show_pc_files());
            }
            return;
        }
        let side = r.width() >= 460.0;
        const GAP: f32 = 9.0;
        let room = if side { area.width() } else { area.height() } - GAP * (ids.len() - 1) as f32;
        let weights: Vec<f32> = ids.iter().map(|i| self.list(*i).unwrap().weight).collect();
        let sum: f32 = weights.iter().sum();
        let mut at = if side { area.left() } else { area.top() };
        for (i, id) in ids.iter().enumerate() {
            let len = room * weights[i] / sum;
            let card = if side {
                Rect::from_min_size(pos2(at, area.top()), vec2(len, area.height()))
            } else {
                Rect::from_min_size(pos2(area.left(), at), vec2(area.width(), len))
            };
            self.file_card(ui, *id, card);
            at += len + GAP;
            let Some(next) = ids.get(i + 1) else { break };
            let hit = if side {
                Rect::from_min_size(pos2(at - GAP, area.top()), vec2(GAP, area.height()))
            } else {
                Rect::from_min_size(pos2(area.left(), at - GAP), vec2(area.width(), GAP))
            };
            let (drag, even) = kit::divider(ui, hit, hit.shrink(3.0), Id::unique(("list divider", *id)), side, "Drag to resize, double-click to even out");
            let two = weights[i] + weights[i + 1];
            if let Some(p) = drag {
                let from = if side { p.x - card.left() } else { p.y - card.top() };
                let least = 0.15 * two;
                let w = ((from - GAP / 2.0) / room * sum).clamp(least, two - least);
                self.list_mut(*id).unwrap().weight = w;
                self.list_mut(*next).unwrap().weight = two - w;
            }
            if even {
                ids.iter().for_each(|i| self.list_mut(*i).unwrap().weight = 1.0);
            }
        }
    }

    fn file_card(&mut self, ui: &mut Ui, id: u64, r: Rect) {
        let hidden = self.book.settings.hidden_files;
        let pinned = self.pins.iter().any(|l| l.id == id);
        let entries = self.list_mut(id).unwrap().shown(hidden);
        let l = self.list(id).unwrap();
        let (name, color) = self.fs_look(&l.fs);
        let (key, up) = (l.key(), l.fs.up());
        let focused = ui.memory(|m| m.has_focus(key));
        let p = ui.painter().clone();
        p.rect(r, 6.0, PANEL, Stroke::new(1.0, LINE), StrokeKind::Inside);
        p.rect_filled(Rect::from_min_size(r.min, vec2(r.width(), 3.0)), kit::top_round(4), color);

        // Name, what it follows, and the pin.
        let y = r.top() + 20.0;
        p.circle_filled(pos2(r.left() + 11.0, y), 4.5, color);
        let pin = Rect::from_center_size(pos2(r.right() - 17.0, y), vec2(26.0, 26.0));
        let tip = if pinned { "Unpin this list" } else { "Pin this list so it stays" };
        if kit::icon_button(ui, pin, key.with("pin"), if pinned { Icon::Pinned } else { Icon::Pin }, tip, if pinned { LAMP } else { TEXT }, true) {
            self.later(move |a| a.toggle_pin(id));
        }
        let end = kit::label(&p, r.left() + 23.0, y, pin.left() - r.left() - 27.0, &name, bold(15.0), TEXT);
        let count = match entries.len() {
            1 => "1 item".to_owned(),
            n => format!("{n} items"),
        };
        let l = self.list(id).unwrap();
        let info = match (pinned, l.loaded) {
            (_, false) => String::new(),
            (true, _) => count,
            (false, _) => format!("follows terminal, {count}"),
        };
        kit::label(&p, end + 7.0, y - 0.5, pin.left() - end - 9.0, &info, theme::ui(13.0), MUTED);

        self.path_bar(ui, id, Rect::from_min_size(pos2(r.left() + 8.0, r.top() + 34.0), vec2(r.width() - 16.0, 24.0)));
        self.tool_row(ui, id, Rect::from_min_size(pos2(r.left() + 5.0, r.top() + 60.0), vec2(r.width() - 10.0, 26.0)));

        // The files themselves.
        let view = Rect::from_min_max(pos2(r.left() + 3.0, r.top() + HEAD), pos2(r.right() - 2.0, r.bottom() - 4.0));
        if view.height() < 10.0 {
            return;
        }
        let bg = ui.interact(view, key, Sense::CLICK | Sense::FOCUSABLE);
        if bg.is_pointer_button_down_on() || bg.clicked() {
            ui.memory_mut(|m| m.request_focus(key));
        }
        if bg.clicked() || bg.secondary_clicked() {
            self.list_mut(id).unwrap().chosen.clear();
        }
        if bg.secondary_clicked() {
            let at = ui.ctx().pointer_latest_pos().unwrap_or(view.center());
            self.menu = Some(Menu::new(at, self.list_items(id)));
        }
        if focused {
            self.file_keys(ui, id, &entries, view.height());
        }
        // Anywhere in the list means the folder it shows; a folder's own row replaces this.
        let over = self.pointer(ui.ctx()).filter(|p| r.contains(*p));
        if over.is_some() && up && matches!(self.drag, Some(Drag::Files { .. } | Drag::Explorer)) {
            let l = self.list(id).unwrap();
            let own = matches!(&self.drag, Some(Drag::Files { fs, paths }) if fs.same(&l.fs) && paths.iter().all(|p| rpath::parent(p) == l.path));
            if !own && l.loaded {
                self.drop = Some(Drop::Files { list: id, dir: l.path.clone() });
            }
        }

        let l = self.list(id).unwrap();
        let note = if !up {
            Some(match l.fs.link().map(|k| k.state()) {
                Some(crate::ssh::State::Connecting) => "Waiting for the connection".into(),
                Some(crate::ssh::State::Lost { .. }) => "Connection lost. Reconnecting.".into(),
                _ => "Not connected".into(),
            })
        } else if let Some(e) = &l.error {
            Some(e.clone())
        } else if !l.loaded {
            Some("Opening".into())
        } else if entries.is_empty() && l.naming.is_none() {
            Some(if l.filter.is_empty() { "This folder is empty. Drop files here.".into() } else { format!("Nothing here matches {}", l.filter) })
        } else {
            None
        };
        if let Some(t) = &note {
            kit::paragraph(&p, pos2(view.left() + 10.0, view.top() + 8.0), view.width() - 20.0, t, MUTED);
        }
        let new = matches!(l.naming, Some((Naming::Folder | Naming::File, ..)));
        let mut offset = l.offset;
        let head = if new { ROW } else { 0.0 };
        if new {
            let dir = matches!(l.naming, Some((Naming::Folder, ..)));
            let row = Rect::from_min_size(view.min, vec2(view.width(), ROW));
            self.name_field(ui, id, row, dir);
        }
        let view = Rect::from_min_max(pos2(view.left(), view.top() + head), view.max);
        if up && ready(self.list(id)) {
            kit::rows(ui, view, key.with("rows"), &mut offset, entries.len(), ROW, |ui, i, r| self.file_row(ui, id, &entries, i, r));
            if let Some(l) = self.list_mut(id) {
                l.offset = offset;
            }
        }
        if matches!(&self.drop, Some(Drop::Files { list, dir }) if *list == id && self.list(id).is_some_and(|l| l.path == *dir)) {
            p.rect_stroke(r, 6.0, Stroke::new(2.0, LAMP), StrokeKind::Inside);
        } else if focused {
            p.rect_stroke(r, 6.0, Stroke::new(1.0, MUTED.gamma_multiply(0.6)), StrokeKind::Inside);
        }
    }

    /// The folder as links, or a field to type one. Click beside the links to type.
    fn path_bar(&mut self, ui: &mut Ui, id: u64, r: Rect) {
        let key = Id::unique(("path", id));
        let l = self.list_mut(id).unwrap();
        if let Some((text, fresh)) = &mut l.typing {
            if *fresh && kit::takes_focus(ui) {
                *fresh = false;
                ui.memory_mut(|m| m.request_focus(key));
                kit::select_text(ui.ctx(), key, text.chars().count());
            }
            let f = kit::field(ui, r, key, text, Field { mono: true, small: true, ..Default::default() });
            if f.lost_focus() {
                let (typed, _) = l.typing.take().unwrap();
                let list = l.key();
                if ui.input(|i| i.key_pressed(Key::Enter)) && !typed.trim().is_empty() {
                    let to = match l.fs {
                        Fs::Pc if typed.contains(':') || typed.starts_with(r"\\") => from_windows(typed.trim()),
                        _ => rpath::resolve(&l.path, l.home.as_deref().unwrap_or("/"), typed.trim()),
                    };
                    self.go(id, Some(to));
                }
                ui.memory_mut(|m| m.request_focus(list));
            }
            return;
        }
        if l.path.is_empty() {
            return;
        }
        let (path, text) = (l.path.clone(), l.shown_path(&l.path));
        let bg = ui.interact(r, key.with("bg"), Sense::CLICK).on_hover_cursor(egui::CursorIcon::Text);
        if bg.clicked() {
            l.typing = Some((text.clone(), true));
        }
        if bg.hovered() {
            ui.painter().rect_filled(r, 4.0, kit::HOVER);
        }
        bg.on_hover_text(format!("{text}\nClick to type a folder path"));
        let parts = rpath::parts(&path);
        let pc = matches!(self.list(id).unwrap().fs, Fs::Pc);
        let full = |n: usize| format!("/{}", parts[..n].join("/"));
        let from = parts.len().saturating_sub(3);
        let mut crumbs: Vec<(String, String)> = vec![(if pc { "PC".into() } else { "/".into() }, "/".into())];
        if from > 0 {
            crumbs.push(("…".into(), full(from)));
        }
        crumbs.extend((from..parts.len()).map(|i| (parts[i].to_owned(), full(i + 1))));
        let p = ui.painter_at(r);
        let font = mono(13.5);
        let width = |s: &str| p.layout_no_wrap(s.to_owned(), font.clone(), TEXT).size().x;
        // Drop from the left when there isn't room for all of it.
        while crumbs.len() > 2 && crumbs.iter().map(|c| width(&c.0) + 13.0).sum::<f32>() > r.width() - 8.0 {
            crumbs.remove(if crumbs[1].0 == "…" { 2 } else { 1 });
        }
        let (mut x, y, n) = (r.left() + 3.0, r.center().y, crumbs.len());
        for (i, (name, to)) in crumbs.into_iter().enumerate() {
            let w = width(&name).min(r.right() - x - 4.0);
            let hit = Rect::from_min_size(pos2(x - 2.0, r.top() + 2.0), vec2(w + 4.0, r.height() - 4.0));
            let resp = ui.interact(hit, key.with(i), Sense::CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            let c = if resp.hovered() { LAMP } else { TEXT };
            kit::label(&p, x, y, w + 1.0, &name, font.clone(), c);
            x += w + 4.0;
            if i + 1 < n && !(i == 0 && !pc) {
                kit::label(&p, x, y, 10.0, "/", font.clone(), MUTED);
                x += 11.0;
            } else {
                x += 3.0;
            }
            if resp.clicked() {
                self.go(id, Some(to));
            }
        }
    }

    fn tool_row(&mut self, ui: &mut Ui, id: u64, r: Rect) {
        let l = self.list(id).unwrap();
        let key = Id::unique(("tools", id));
        let up_to = (l.path != "/" && !l.path.is_empty()).then(|| rpath::parent(&l.path).to_owned());
        let (back, fwd, home) = (l.back.last().cloned(), l.forward.last().cloned(), l.home.clone());
        let step = if r.width() < 250.0 { 24.0 } else { 28.0 };
        let mut x = r.left() + step / 2.0;
        let mut hit = |ui: &mut Ui, i: Icon, tip: &str, on: bool| {
            let b = Rect::from_center_size(pos2(x, r.center().y), vec2(step - 1.0, 26.0));
            x += step;
            kit::icon_button(ui, b, key.with(tip), i, tip, TEXT, on)
        };
        if hit(ui, Icon::Back, "Back", back.is_some()) {
            let l = self.list_mut(id).unwrap();
            l.back.pop();
            l.forward.push(l.path.clone());
            self.load(id, back, false);
        }
        if hit(ui, Icon::Forward, "Forward", fwd.is_some()) {
            let l = self.list_mut(id).unwrap();
            l.forward.pop();
            l.back.push(l.path.clone());
            self.load(id, fwd, false);
        }
        if hit(ui, Icon::Up, "Up one folder", up_to.is_some()) {
            self.go_up(id);
        }
        if hit(ui, Icon::Home, "Home folder", true) {
            self.go(id, home);
        }
        if hit(ui, Icon::Refresh, "Refresh", true) {
            self.refresh(id);
        }
        let more = Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(26.0, 26.0));
        if kit::icon_button(ui, more, key.with("more"), Icon::More, "More", TEXT, true) {
            self.menu = Some(Menu::new(pos2(more.right() - 230.0, more.bottom()), self.list_items(id)));
        }
        let field = Rect::from_min_max(pos2(x - step / 2.0 + 5.0, r.top() + 0.5), pos2(more.left() - 4.0, r.bottom() - 0.5));
        if field.width() > 44.0 {
            let l = self.list_mut(id).unwrap();
            let f = kit::field(ui, field, key.with("filter"), &mut l.filter, Field { hint: "Filter", small: true, ..Default::default() });
            if f.lost_focus() {
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    l.filter.clear();
                }
                let k = l.key();
                if ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape)) {
                    ui.memory_mut(|m| m.request_focus(k));
                }
            }
        }
    }
    fn go_up(&mut self, id: u64) {
        let Some(l) = self.list_mut(id).filter(|l| l.path != "/" && !l.path.is_empty()) else { return };
        let (to, from) = (rpath::parent(&l.path).to_owned(), rpath::name(&l.path).to_owned());
        l.choose = Some(from);
        self.go(id, Some(to));
    }

    fn file_row(&mut self, ui: &mut Ui, id: u64, all: &[Entry], i: usize, r: Rect) {
        let e = &all[i];
        let Some(l) = self.list(id) else { return };
        if matches!(&l.naming, Some((Naming::Rename(n), ..)) if *n == e.name) {
            return self.name_field(ui, id, r, e.dir);
        }
        let key = l.key();
        let r = r.shrink2(vec2(3.0, 0.5));
        let (chosen, on_cursor) = (l.chosen.contains(&e.name), l.cursor.as_ref() == Some(&e.name));
        let resp = ui.interact(r, key.with(&e.name), Sense::CLICK | Sense::DRAG);
        let p = ui.painter().clone();
        if chosen {
            p.rect_filled(r, 4.0, RAISED);
        } else if resp.contains_pointer() && self.drag.is_none() {
            p.rect_filled(r, 4.0, kit::HOVER);
        }
        if on_cursor && ui.memory(|m| m.has_focus(key)) {
            p.rect_stroke(r, 4.0, Stroke::new(1.0, MUTED.gamma_multiply(0.7)), StrokeKind::Inside);
        }
        let y = r.center().y;
        let fade = if e.hidden { 0.65 } else { 1.0 };
        let (icon, c) = if e.dir { (Icon::Folder, LAMP) } else { (Icon::File, MUTED) };
        kit::icon(&p, pos2(r.left() + 13.0, y), icon, c.gamma_multiply(fade));
        let size = if e.dir { String::new() } else { rpath::size_text(e.size) };
        let right = kit::label_right(&p, r.right() - 11.0, y - 0.5, 90.0, &size, theme::ui(13.0), MUTED);
        let end = kit::label(&p, r.left() + 28.0, y, right - r.left() - 38.0, &e.name, bold(15.0), TEXT.gamma_multiply(fade));
        if e.link {
            kit::label(&p, end + 6.0, y, right - end - 12.0, "link", theme::ui(12.5), MUTED);
        }

        let pressed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.any_pressed());
        if pressed || resp.clicked() || resp.secondary_clicked() {
            ui.memory_mut(|m| m.request_focus(key));
        }
        let m = ui.input(|i| i.modifiers);
        // Picking on press feels right, but a press on several picked files may start a drag.
        if pressed && !(chosen && !m.ctrl && !m.shift) || resp.clicked() && !m.ctrl && !m.shift {
            let l = self.list_mut(id).unwrap();
            if m.shift && let Some(a) = l.anchor.as_ref().and_then(|a| all.iter().position(|e| e.name == *a)) {
                l.chosen = all[a.min(i)..=a.max(i)].iter().map(|e| e.name.clone()).collect();
            } else if m.ctrl {
                if !l.chosen.remove(&e.name) {
                    l.chosen.insert(e.name.clone());
                }
                l.anchor = Some(e.name.clone());
            } else {
                l.chosen = BTreeSet::from([e.name.clone()]);
                l.anchor = Some(e.name.clone());
            }
            l.cursor = Some(e.name.clone());
        }
        if resp.double_clicked() && !m.ctrl && !m.shift {
            self.open_entry(id, e);
        }
        if resp.drag_started_by(PointerButton::Primary) {
            let l = self.list(id).unwrap();
            self.drag = Some(Drag::Files { fs: l.fs.clone(), paths: l.chosen_paths() });
        }
        if resp.secondary_clicked() {
            let l = self.list_mut(id).unwrap();
            if !l.chosen.contains(&e.name) {
                l.chosen = BTreeSet::from([e.name.clone()]);
            }
            l.cursor = Some(e.name.clone());
            let at = ui.ctx().pointer_latest_pos().unwrap_or(r.center());
            self.menu = Some(Menu::new(at, self.file_items(id, e.clone())));
        }
        // A folder takes files dropped on its row.
        if e.dir
            && matches!(self.drag, Some(Drag::Files { .. } | Drag::Explorer))
            && self.pointer(ui.ctx()).is_some_and(|p| r.contains(p) && ui.clip_rect().contains(p))
        {
            let l = self.list(id).unwrap();
            let dir = rpath::join(&l.path, &e.name);
            let itself = matches!(&self.drag, Some(Drag::Files { fs, paths }) if fs.same(&l.fs) && paths.contains(&dir));
            if !itself {
                self.drop = Some(Drop::Files { list: id, dir });
                p.rect(r, 4.0, LAMP.gamma_multiply(0.14), Stroke::new(1.5, LAMP), StrokeKind::Inside);
            }
        }
    }

    fn name_field(&mut self, ui: &mut Ui, id: u64, r: Rect, dir: bool) {
        let key = Id::unique(("name", id));
        let (icon, c) = if dir { (Icon::Folder, LAMP) } else { (Icon::File, MUTED) };
        kit::icon(ui.painter(), pos2(r.left() + 16.0, r.center().y), icon, c);
        let l = self.list_mut(id).unwrap();
        let Some((what, text, fresh)) = &mut l.naming else { return };
        if *fresh && kit::takes_focus(ui) {
            *fresh = false;
            ui.memory_mut(|m| m.request_focus(key));
            // Keeps the extension when typing over the name.
            let stem = text.rfind('.').filter(|i| *i > 0 && !dir).unwrap_or(text.len());
            kit::select_text(ui.ctx(), key, text[..stem].chars().count());
        }
        let _ = what;
        let f = kit::field(ui, Rect::from_min_max(pos2(r.left() + 28.0, r.top() + 1.0), pos2(r.right() - 6.0, r.bottom() - 1.0)), key, text, Field::default());
        if f.lost_focus() {
            let k = l.key();
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                l.naming = None;
            } else {
                self.finish_naming(id);
            }
            ui.memory_mut(|m| m.request_focus(k));
        }
    }

    fn file_keys(&mut self, ui: &Ui, id: u64, all: &[Entry], view: f32) {
        if !self.dialogs.is_empty() || self.menu.is_some() {
            return;
        }
        let l = self.list_mut(id).unwrap();
        kit::hold_keys(ui, l.key());
        let m = ui.input(|i| i.modifiers);
        let hit = |k: Key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, k) || i.consume_key(Modifiers::SHIFT, k));
        let ctrl = |k: Key| ui.input_mut(|i| i.consume_key(Modifiers::CTRL, k));
        let now = l.cursor.as_ref().and_then(|c| all.iter().position(|e| e.name == *c));
        let page = (view / ROW) as i32 - 1;
        let step = [(Key::ArrowDown, 1), (Key::ArrowUp, -1), (Key::PageDown, page), (Key::PageUp, -page), (Key::Home, -1 << 20), (Key::End, 1 << 20)];
        let mut to = step.iter().find(|(k, _)| hit(*k)).map(|(_, by)| now.map_or(if *by == 1 { -1 } else { 0 }, |n| n as i32) + by);
        // Typing a letter jumps to the next name that starts with it.
        let typed = ui.input(|i| i.events.iter().find_map(|e| if let egui::Event::Text(t) = e { Some(t.to_lowercase()) } else { None }));
        if let Some(t) = typed.filter(|t| !t.trim().is_empty()) {
            let from = now.map_or(0, |n| n + 1);
            let next = (0..all.len()).map(|k| (from + k) % all.len()).find(|k| all[*k].name.to_lowercase().starts_with(&t));
            to = next.map(|n| n as i32).or(to);
        }
        if let Some(to) = to.filter(|_| !all.is_empty()) {
            let to = to.clamp(0, all.len() as i32 - 1) as usize;
            let anchor = l.anchor.as_ref().and_then(|a| all.iter().position(|e| e.name == *a)).filter(|_| m.shift);
            match anchor {
                Some(a) => l.chosen = all[a.min(to)..=a.max(to)].iter().map(|e| e.name.clone()).collect(),
                None => {
                    l.chosen = BTreeSet::from([all[to].name.clone()]);
                    l.anchor = Some(all[to].name.clone());
                }
            }
            l.cursor = Some(all[to].name.clone());
            kit::reveal(&mut l.offset, view, ROW, to);
            return;
        }
        if ctrl(Key::A) {
            l.chosen = all.iter().map(|e| e.name.clone()).collect();
        } else if ctrl(Key::C) {
            self.copy_chosen(id);
        } else if ctrl(Key::V) {
            self.paste_files(id);
        } else if ctrl(Key::L) {
            l.typing = Some((l.shown_path(&l.path), true));
        } else if hit(Key::Backspace) {
            self.go_up(id);
        } else if hit(Key::Delete) {
            self.ask_delete_files(id);
        } else if hit(Key::F5) {
            self.refresh(id);
        } else if hit(Key::F2) {
            if let Some(n) = now {
                self.start_naming(id, Naming::Rename(all[n].name.clone()));
            }
        } else if hit(Key::Enter) {
            if let Some(n) = now {
                self.open_entry(id, &all[n]);
            }
        } else if hit(Key::Escape) || hit(Key::Tab) {
            l.chosen.clear();
            self.focus_terminal();
        }
    }

    fn file_items(&self, id: u64, e: Entry) -> Vec<Item> {
        let l = self.list(id).unwrap();
        let (one, n) = (l.chosen.len() == 1, l.chosen.len());
        let path = rpath::join(&l.path, &e.name);
        let pc = l.fs.is_pc();
        let mut v = vec![];
        if one {
            let (e2, dir) = (e.clone(), path.clone());
            v.push(Item::new(if e.dir { "Open" } else { "Edit" }, move |a| a.open_entry(id, &e2)).hint("Enter"));
            if e.dir {
                v.push(Item::new("Open terminal here", move |a| a.terminal_here(id, dir)));
            } else {
                v.push(Item::new("Choose editor", |a| a.editor_menu()));
            }
        }
        let first = v.len();
        v.push(Item::new(if one { "Copy".into() } else { format!("Copy {n} items") }, move |a| a.copy_chosen(id)).hint("Ctrl+C"));
        if !pc {
            v.push(Item::new("Download to this PC", move |a| a.download(id)));
        }
        if first > 0 {
            let last = v.len() - if pc { 1 } else { 2 };
            v[last].line_before = true;
        }
        let shown = if one { l.shown_path(&path) } else { l.chosen_paths().iter().map(|p| l.shown_path(p)).collect::<Vec<_>>().join("\r\n") };
        v.push(Item::new("Copy path", move |a| {
            a.say(format!("Path copied: {}", shown.lines().next().unwrap_or_default()));
            a.set_clipboard(shown);
        }));
        if one {
            v.push(Item::new("Rename", move |a| a.start_naming(id, Naming::Rename(e.name))).hint("F2").line());
        }
        v.push(Item::new(if one { "Delete".into() } else { format!("Delete {n} items") }, move |a| a.ask_delete_files(id)).hint("Del").danger());
        v
    }

    fn list_items(&self, id: u64) -> Vec<Item> {
        let l = self.list(id).unwrap();
        let (name, _) = self.fs_look(&l.fs);
        let (here, shown, sort, pc) = (l.path.clone(), l.shown_path(&l.path), l.sort, l.fs.is_pc());
        let hidden = self.book.settings.hidden_files;
        let by = |text: &str, s: Sort| {
            Item::new(text, move |a: &mut App| {
                if let Some(l) = a.list_mut(id) {
                    l.sort = s;
                }
            })
            .tick(sort == s)
        };
        let mut v = vec![
            Item::new("Paste", move |a| a.paste_files(id)).hint("Ctrl+V"),
            Item::new("New folder", move |a| a.start_naming(id, Naming::Folder)),
            Item::new("New file", move |a| a.start_naming(id, Naming::File)),
        ];
        if !pc {
            v.push(Item::new("Upload from this PC", move |a| a.upload(id)));
        }
        v.extend([
            Item::new("Open terminal here", move |a| a.terminal_here(id, here)).line(),
            Item::new(format!("Open another list for {name}"), move |a| a.another_list(id)),
        ]);
        if !pc {
            v.push(Item::new("Show files on this PC", |a| a.show_pc_files()));
        }
        v.extend([
            Item::new("Copy path", move |a| {
                a.say(format!("Path copied: {shown}"));
                a.set_clipboard(shown);
            }),
            by("Sort by name", Sort::Name).line(),
            by("Sort by size", Sort::Size),
            by("Newest first", Sort::Newest),
            Item::new("Show hidden files", |a| {
                a.book.settings.hidden_files = !a.book.settings.hidden_files;
                a.dirty = true;
            })
            .tick(hidden)
            .line(),
            Item::new("Choose editor", |a| a.editor_menu()),
        ]);
        v
    }

    // ---- Copies and files being edited, at the bottom

    fn copies_height(&self) -> f32 {
        let n = self.queue.jobs.len() + self.edits.len();
        if n == 0 { 40.0 } else { 36.0 + 46.0 * n.min(4) as f32 }
    }
    /// Finished copies leave by themselves; failed ones stay until cleared.
    fn tidy_copies(&mut self, ui: &Ui) {
        const STAY: std::time::Duration = std::time::Duration::from_secs(20);
        let now = std::time::Instant::now();
        let finished = &mut self.finished;
        self.queue.jobs.retain(|j| {
            if j.state() != JobState::Done {
                return true;
            }
            let age = now - *finished.entry(j.id).or_insert(now);
            ui.ctx().request_repaint_after(STAY.saturating_sub(age) + std::time::Duration::from_millis(50));
            age < STAY
        });
        let jobs = &self.queue.jobs;
        finished.retain(|id, _| jobs.iter().any(|j| j.id == *id));
    }
    fn copies(&mut self, ui: &mut Ui, r: Rect) {
        let p = ui.painter().clone();
        p.hline(r.x_range(), r.top(), Stroke::new(1.0, LINE));
        let (jobs, edits) = (self.queue.jobs.clone(), self.edits.clone());
        let y = r.top() + 18.0;
        let running = jobs.iter().filter(|j| !j.over()).count();
        let title = match (running, edits.len()) {
            (0, 0) => "No copies running".to_owned(),
            (0, 1) => "1 file open in your editor".to_owned(),
            (0, n) => format!("{n} files open in your editor"),
            (1, _) => "1 copy running".to_owned(),
            (n, _) => format!("{n} copies running"),
        };
        let clear = jobs.iter().any(|j| j.over());
        kit::label(&p, r.left() + 5.0, y, r.width() - if clear { 60.0 } else { 10.0 }, &title, theme::ui(14.0), MUTED);
        if clear {
            let w = p.layout_no_wrap("Clear".into(), theme::ui(14.0), LAMP).size().x;
            if kit::link(ui, r.right() - w - 5.0, y, Id::unique("clear copies"), "Clear", theme::ui(14.0)).0.clicked() {
                self.queue.clear();
            }
        }
        let n = jobs.len() + edits.len();
        if n == 0 {
            return;
        }
        let view = Rect::from_min_max(pos2(r.left(), r.top() + 32.0), pos2(r.right(), r.bottom() - 4.0));
        let mut offset = ui.data(|d| d.get_temp(Id::unique("copies offset"))).unwrap_or(0.0);
        kit::rows(ui, view, Id::unique("copies"), &mut offset, n, 46.0, |ui, i, r| {
            // The newest is on top.
            if i < jobs.len() {
                self.job_row(ui, &jobs[jobs.len() - 1 - i], r);
            } else {
                self.edit_row(ui, &edits[i - jobs.len()], r);
            }
        });
        ui.data_mut(|d| d.insert_temp(Id::unique("copies offset"), offset));
    }

    fn job_row(&mut self, ui: &mut Ui, j: &Arc<crate::transfer::Job>, r: Rect) {
        let g = j.progress.lock().clone();
        let p = ui.painter().clone();
        let key = Id::unique(("job", j.id));
        let share = if g.total > 0 { (g.done as f32 / g.total as f32).min(1.0) } else { 0.0 };
        let bytes = |b: f64| rpath::size_text(b as u64);
        let place = self.fs_look(&j.req.to).0;
        let left = (g.rate > 1.0).then(|| (g.total.saturating_sub(g.done)) as f64 / g.rate);
        let time = |s: f64| if s < 60.0 { format!("{} s left", s.ceil()) } else if s < 3600.0 { format!("{} min left", (s / 60.0).ceil()) } else { format!("{:.1} h left", s / 3600.0) };
        let (text, c) = match &g.state {
            JobState::Waiting => ("Waiting for its turn".to_owned(), MUTED),
            JobState::Counting => ("Looking through the files".into(), MUTED),
            JobState::Copying if g.on_server => ("The server is copying it".into(), MUTED),
            JobState::Copying => (
                match left {
                    Some(s) => format!("{} of {}, {}/s, {}", bytes(g.done as f64), bytes(g.total as f64), bytes(g.rate), time(s)),
                    None => format!("{} of {}", bytes(g.done as f64), bytes(g.total as f64)),
                },
                MUTED,
            ),
            JobState::Paused(who) => (format!("Paused until {who} is back"), LAMP),
            JobState::Done if g.skipped_links > 0 => (format!("Done, {} links to folders left out", g.skipped_links), MOSS),
            JobState::Done => ("Done".into(), MOSS),
            JobState::Failed(e) => (e.clone(), CORAL),
            JobState::Cancelled => ("Cancelled".into(), MUTED),
        };
        let over = j.over();
        let mut right = r.right() - 14.0;
        let mut act = |ui: &mut Ui, i: Icon, tip: &str| {
            let b = Rect::from_center_size(pos2(right, r.top() + 12.0), vec2(24.0, 24.0));
            right -= 25.0;
            kit::icon_button(ui, b, key.with(tip), i, tip, MUTED, true)
        };
        if !over && act(ui, Icon::Close, "Cancel") {
            j.cancel();
        }
        if matches!(g.state, JobState::Failed(_)) && act(ui, Icon::Retry, "Try again. Carries on where it stopped.") {
            self.queue.retry(j.id);
        }
        let title = format!("{} to {}:{}", j.req.title(), place, rpath::name(&j.req.dir));
        kit::label(&p, r.left() + 5.0, r.top() + 12.0, right - r.left() - 4.0, &title, theme::ui(14.0), TEXT);
        let resp = ui.interact(Rect::from_min_max(pos2(r.left(), r.top() + 22.0), r.max), key, Sense::HOVER);
        kit::label(&p, r.left() + 5.0, r.top() + 29.0, r.width() - 10.0, &text, theme::ui(12.5), c);
        if matches!(g.state, JobState::Failed(_)) {
            resp.on_hover_text(text);
        }
        if !over {
            let bar = Rect::from_min_size(pos2(r.left() + 5.0, r.top() + 39.0), vec2(r.width() - 10.0, 3.0));
            p.rect_filled(bar, 1.5, LINE);
            p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * share, 3.0)), 1.5, if matches!(g.state, JobState::Paused(_)) { MUTED } else { LAMP });
        }
    }

    fn edit_row(&mut self, ui: &mut Ui, e: &Arc<Edit>, r: Rect) {
        let p = ui.painter().clone();
        let key = Id::unique(("edit", &e.local));
        let (text, c) = match e.state() {
            EditState::Opening => ("Opening in your editor".to_owned(), MUTED),
            EditState::Open(None) => ("Open in your editor. Saving uploads it.".into(), MUTED),
            EditState::Open(Some(t)) => {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(30));
                let m = t.elapsed().as_secs() / 60;
                (if m == 0 { "Saved and uploaded just now".into() } else { format!("Saved and uploaded {m} min ago") }, MOSS)
            }
            EditState::Uploading => ("Uploading".into(), LAMP),
            EditState::Clash => ("Changed on the server too".into(), CORAL),
            EditState::Failed(w) => (w, CORAL),
            EditState::Ended => ("Closed".into(), MUTED),
        };
        let b = Rect::from_center_size(pos2(r.right() - 14.0, r.top() + 12.0), vec2(24.0, 24.0));
        if kit::icon_button(ui, b, key, Icon::Close, "Stop uploading changes", MUTED, true) {
            e.end();
        }
        let title = format!("{} on {}", e.name(), self.fs_look(&e.fs).0);
        kit::label(&p, r.left() + 5.0, r.top() + 12.0, r.width() - 36.0, &title, theme::ui(14.0), TEXT);
        kit::label(&p, r.left() + 5.0, r.top() + 29.0, r.width() - 10.0, &text, theme::ui(12.5), c);
    }
}

/// True when there is a listing to show.
fn ready(l: Option<&FileList>) -> bool {
    l.is_some_and(|l| l.error.is_none() && l.loaded)
}
