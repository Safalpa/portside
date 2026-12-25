//! Copies between servers and this PC, a few at a time, resuming after a dropped connection.

use crate::bus::{Msg, Shared};
use crate::files::{Fs, first_line};
use crate::rpath;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Semaphore, watch};

const AT_ONCE: usize = 3;
const FILES_AT_ONCE: usize = 4;
/// Rewritten when resuming, in case the last pieces before a drop arrived incomplete.
const REWIND: u64 = 4 << 20;

/// What to do with something that is already there. Decided once for the whole copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Clone)]
pub struct Request {
    pub from: Fs,
    pub paths: Vec<String>,
    pub to: Fs,
    pub dir: String,
    pub clash: Clash,
}

impl Request {
    pub fn title(&self) -> String {
        match &self.paths[..] {
            [one] => rpath::name(one).to_owned(),
            many => format!("{} items", many.len()),
        }
    }

    /// Refuses copies that can't work.
    pub fn check(&self) -> Result<(), String> {
        for p in &self.paths {
            if self.from.same(&self.to) && rpath::inside(&self.dir, p) {
                return Err(format!("{} can't be copied into itself.", rpath::name(p)));
            }
        }
        Ok(())
    }

    /// The names already present where this is going.
    pub async fn clashes(&self) -> Result<Vec<String>, String> {
        if self.in_place() {
            return Ok(vec![]); // Copying beside the original always makes a second one.
        }
        let there = self.to.list(&self.dir).await?;
        let same = |a: &str, b: &str| if self.to.is_pc() { a.eq_ignore_ascii_case(b) } else { a == b };
        let names = self.paths.iter().map(|p| self.target_name(p));
        Ok(names.filter(|n| there.iter().any(|e| same(&e.name, n))).collect())
    }

    fn in_place(&self) -> bool {
        self.from.same(&self.to) && self.paths.iter().all(|p| rpath::parent(p) == self.dir.trim_end_matches('/') || rpath::parent(p) == self.dir)
    }
    fn target_name(&self, p: &str) -> String {
        if self.to.is_pc() { rpath::windows_name(rpath::name(p)) } else { rpath::name(p).to_owned() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Waiting,
    Counting,
    Copying,
    /// Waiting for this server to come back.
    Paused(String),
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub state: JobState,
    pub done: u64,
    pub total: u64,
    pub files: usize,
    pub files_total: usize,
    /// Bytes a second, smoothed.
    pub rate: f64,
    /// The server does the copy itself and reports nothing until it finishes.
    pub on_server: bool,
    /// Links to folders are left out, since they could lead anywhere or in circles.
    pub skipped_links: usize,
    mark: (Instant, u64),
}

pub struct Job {
    pub id: u64,
    pub req: Request,
    pub progress: Mutex<Progress>,
    shared: Arc<Shared>,
    cancel: watch::Sender<bool>,
    /// Where each item goes. Fixed on the first try so that a retry doesn't make more copies.
    targets: Mutex<Option<Vec<(String, String)>>>,
    finished: Mutex<HashSet<String>>,
    parts: Mutex<HashMap<String, ()>>,
}

pub struct Queue {
    shared: Arc<Shared>,
    pub jobs: Vec<Arc<Job>>,
    slots: Arc<Semaphore>,
    next: u64,
}

impl Queue {
    pub fn new(shared: Arc<Shared>) -> Queue {
        Queue { shared, jobs: vec![], slots: Arc::new(Semaphore::new(AT_ONCE)), next: 0 }
    }

    pub fn add(&mut self, req: Request) -> Arc<Job> {
        self.next += 1;
        let progress = Progress {
            state: JobState::Waiting,
            done: 0,
            total: 0,
            files: 0,
            files_total: 0,
            rate: 0.0,
            on_server: false,
            skipped_links: 0,
            mark: (Instant::now(), 0),
        };
        let job = Arc::new(Job {
            id: self.next,
            req,
            progress: Mutex::new(progress),
            shared: self.shared.clone(),
            cancel: watch::Sender::new(false),
            targets: Mutex::default(),
            finished: Mutex::default(),
            parts: Mutex::default(),
        });
        self.jobs.push(job.clone());
        self.start(job.clone());
        job
    }

    fn start(&self, job: Arc<Job>) {
        let slots = self.slots.clone();
        self.shared.rt.spawn(async move {
            let mut stop = job.cancel.subscribe();
            let slot = tokio::select! {
                s = slots.acquire_owned() => s.ok(),
                _ = stop.wait_for(|c| *c) => None,
            };
            let end = if slot.is_some() { job.clone().run().await } else { JobState::Cancelled };
            if end == JobState::Cancelled {
                job.remove_parts().await;
            }
            job.set(end);
            let (place, dir) = (job.req.to.place(), job.req.dir.clone());
            job.shared.bus.send(Msg::Changed { place, dir });
        });
    }

    pub fn retry(&self, id: u64) {
        if let Some(j) = self.jobs.iter().find(|j| j.id == id && matches!(j.state(), JobState::Failed(_))) {
            j.set(JobState::Waiting);
            self.start(j.clone());
        }
    }

    /// Takes finished jobs off the list.
    pub fn clear(&mut self) {
        self.jobs.retain(|j| !j.over());
    }
    pub fn busy(&self) -> bool {
        self.jobs.iter().any(|j| !j.over())
    }
}

enum Stop {
    Cancelled,
    Failed(String),
}
impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Failed(s)
    }
}

#[derive(Clone)]
struct Item {
    src: String,
    dst: String,
    size: u64,
    mtime: u64,
    mode: u32,
}

impl Job {
    pub fn state(&self) -> JobState {
        self.progress.lock().state.clone()
    }
    pub fn over(&self) -> bool {
        matches!(self.state(), JobState::Done | JobState::Failed(_) | JobState::Cancelled)
    }
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }
    fn set(&self, s: JobState) {
        self.progress.lock().state = s;
        self.shared.bus.wake();
    }

    fn count(&self, bytes: u64) {
        let mut p = self.progress.lock();
        p.done += bytes;
        let (since, from) = p.mark;
        let t = since.elapsed().as_secs_f64();
        if t > 0.25 {
            let now = (p.done.saturating_sub(from)) as f64 / t;
            p.rate = if p.rate == 0.0 { now } else { p.rate * 0.7 + now * 0.3 };
            p.mark = (Instant::now(), p.done);
            drop(p);
            self.shared.bus.wake();
        }
    }

    async fn run(self: Arc<Self>) -> JobState {
        let mut stop = self.cancel.subscribe();
        loop {
            let r = tokio::select! {
                r = self.clone().attempt() => r,
                _ = stop.wait_for(|c| *c) => Err(Stop::Cancelled),
            };
            let why = match r {
                Ok(()) => return JobState::Done,
                Err(Stop::Cancelled) => return JobState::Cancelled,
                Err(Stop::Failed(why)) => why,
            };
            // A dropped connection can show up here just before it is noticed there.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let Some(link) = [&self.req.from, &self.req.to].into_iter().find(|f| !f.up()).and_then(|f| f.link()) else {
                return JobState::Failed(why);
            };
            self.set(JobState::Paused(link.host.name.clone()));
            let back = tokio::select! {
                l = link.wait_live() => l.is_some(),
                _ = stop.wait_for(|c| *c) => return JobState::Cancelled,
            };
            if !back {
                return JobState::Failed(format!("{} is disconnected.", link.host.name));
            }
        }
    }

    async fn attempt(self: Arc<Self>) -> Result<(), Stop> {
        let req = &self.req;
        self.set(JobState::Counting);
        let targets = self.plan().await?;

        if req.from.same(&req.to)
            && let Some(live) = req.to.link().and_then(|l| l.live())
            && targets.iter().all(|(a, b)| rpath::plain(a) && rpath::plain(b))
            && live.probe().await.posix
        {
            return self.copy_on_server(&live, targets).await;
        }

        let mut dirs = vec![];
        let mut items = vec![];
        for (src, dst) in targets {
            self.walk(src, dst, &mut dirs, &mut items).await?;
        }
        {
            let finished = self.finished.lock();
            let mut p = self.progress.lock();
            p.state = JobState::Copying;
            p.total = items.iter().map(|i| i.size).sum();
            p.files_total = items.len();
            items.retain(|i| !finished.contains(&i.dst));
            p.files = p.files_total - items.len();
            p.done = p.total - items.iter().map(|i| i.size).sum::<u64>();
            p.mark = (Instant::now(), p.done);
        }
        for d in dirs {
            match req.to.stat(&d).await? {
                Some(e) if e.dir => {}
                Some(_) => return Err(format!("{} is a file there, so the folder can't be copied.", rpath::name(&d)).into()),
                None => req.to.make_dir(&d).await?,
            }
        }

        let room = Arc::new(Semaphore::new(FILES_AT_ONCE));
        let mut set = tokio::task::JoinSet::new(); // Dropping it on any return stops the rest.
        for item in items {
            let (me, room) = (self.clone(), room.clone());
            set.spawn(async move {
                let _slot = room.acquire_owned().await;
                me.copy_file(&item).await.map_err(|e| format!("{}: {e}", rpath::name(&item.src)))?;
                me.finished.lock().insert(item.dst);
                me.progress.lock().files += 1;
                Ok::<_, String>(())
            });
        }
        while let Some(r) = set.join_next().await {
            r.map_err(|e| e.to_string())??;
        }
        Ok(())
    }

    /// Decides where each item goes.
    async fn plan(&self) -> Result<Vec<(String, String)>, String> {
        if let Some(t) = self.targets.lock().clone() {
            return Ok(t);
        }
        let req = &self.req;
        let there: HashSet<String> = req.to.list(&req.dir).await?.into_iter().map(|e| self.key(&e.name)).collect();
        let clash = if req.in_place() { Clash::KeepBoth } else { req.clash };
        let mut used = there.clone();
        let mut out = vec![];
        for p in &req.paths {
            let mut name = req.target_name(p);
            if used.contains(&self.key(&name)) {
                match clash {
                    Clash::Replace => {}
                    Clash::Skip => continue,
                    Clash::KeepBoth => name = rpath::free_name(&name, |n| used.contains(&self.key(n))),
                }
            }
            used.insert(self.key(&name));
            out.push((p.clone(), rpath::join(&req.dir, &name)));
        }
        *self.targets.lock() = Some(out.clone());
        Ok(out)
    }
    fn key(&self, name: &str) -> String {
        if self.req.to.is_pc() { name.to_lowercase() } else { name.to_owned() }
    }

    async fn walk(&self, src: String, dst: String, dirs: &mut Vec<String>, items: &mut Vec<Item>) -> Result<(), String> {
        let from = &self.req.from;
        let top = from.stat(&src).await?.ok_or_else(|| format!("{} is no longer there.", rpath::name(&src)))?;
        if !top.dir {
            items.push(Item { src, dst, size: top.size, mtime: top.mtime, mode: top.mode });
            return Ok(());
        }
        dirs.push(dst.clone());
        let mut todo = vec![(src, dst)];
        while let Some((s, d)) = todo.pop() {
            for e in from.list(&s).await.map_err(|e| format!("{}: {e}", rpath::name(&s)))? {
                let name = if self.req.to.is_pc() { rpath::windows_name(&e.name) } else { e.name.clone() };
                let (src, dst) = (rpath::join(&s, &e.name), rpath::join(&d, &name));
                if e.dir && e.link {
                    self.progress.lock().skipped_links += 1;
                } else if e.dir {
                    dirs.push(dst.clone());
                    todo.push((src, dst));
                } else {
                    items.push(Item { src, dst, size: e.size, mtime: e.mtime, mode: e.mode });
                }
            }
            let mut p = self.progress.lock();
            p.files_total = items.len();
            p.total = items.iter().map(|i| i.size).sum();
        }
        Ok(())
    }

    async fn copy_file(&self, i: &Item) -> Result<(), String> {
        let (from, to) = (&self.req.from, &self.req.to);
        let dst = to.behind_link(&i.dst).await;
        let existing = to.stat(&dst).await?;
        if existing.as_ref().is_some_and(|e| e.dir) {
            return Err("there is a folder with this name.".into());
        }
        // Replacing keeps the permissions the file had there. Never copies set-user-ID, which would
        // let others on that server run a file from somewhere else as this user.
        let mode = existing.as_ref().map(|e| e.mode).filter(|m| *m > 0).or((i.mode > 0).then_some(i.mode)).map(|m| m & 0o777);
        let part = part_path(&dst, i, self.shared.salt);
        self.parts.lock().insert(part.clone(), ());
        let have = to.part_size(&part).await?;
        let start = if have <= i.size { have.saturating_sub(REWIND) } else { 0 };
        self.count(start);

        let mut r = from.read_from(&i.src, start).await?;
        let mut w = to.write_part(&part, start, mode).await?;
        let mut buf = vec![0u8; 256 << 10];
        let mut at = start;
        loop {
            let n = r.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
            at += n as u64;
            // A log can grow while it is copied; don't let the bar pass its end.
            self.count((n as u64).min(i.size.saturating_sub(at - n as u64)));
        }
        w.flush().await.map_err(|e| e.to_string())?;
        w.shutdown().await.map_err(|e| e.to_string())?;
        drop(w);
        if at < i.size {
            return Err("it became shorter while it was being copied. Try again.".into());
        }
        to.finish(&part, &dst, mode, i.mtime).await?;
        self.parts.lock().remove(&part);
        Ok(())
    }

    async fn copy_on_server(&self, live: &crate::ssh::Live, targets: Vec<(String, String)>) -> Result<(), Stop> {
        {
            let mut p = self.progress.lock();
            (p.state, p.on_server, p.files, p.files_total) = (JobState::Copying, true, 0, targets.len());
        }
        self.shared.bus.wake();
        for (src, dst) in targets {
            let top = self.req.from.stat(&src).await?.ok_or_else(|| format!("{} is no longer there.", rpath::name(&src)))?;
            let (s, d) = (rpath::quote(&src), rpath::quote(&dst));
            let cmd = if top.dir { format!("mkdir -p -- {d} && cp -a -- {s}/. {d}/") } else { format!("cp -a -- {s} {d}") };
            let (code, _, err) = live.exec(&cmd).await?;
            if code != 0 {
                return Err(first_line(&err).into());
            }
            self.progress.lock().files += 1;
            self.shared.bus.wake();
        }
        Ok(())
    }

    async fn remove_parts(&self) {
        let parts: Vec<String> = self.parts.lock().drain().map(|p| p.0).collect();
        for p in parts {
            let _ = self.req.to.delete(&p).await;
        }
    }
}

/// The name holds what the source looked like, so a changed file is never resumed by mistake.
/// The salt keeps others on a shared server from putting a file of theirs there first.
fn part_path(dst: &str, i: &Item, salt: u64) -> String {
    let mut h = DefaultHasher::new();
    (salt, &i.src, i.size, i.mtime).hash(&mut h);
    let name: String = rpath::name(dst).chars().take(80).collect();
    rpath::join(rpath::parent(dst), &format!(".{name}.{:016x}.portside-part", h.finish()))
}
