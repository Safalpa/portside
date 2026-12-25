//! How background work reaches the window.

use crate::{files::Entry, layout::PaneId, local::Shell, ssh::Ask, store::Data, store::KnownHosts};
use parking_lot::Mutex;
use std::sync::{Arc, mpsc};

pub enum Msg {
    /// A connection is up and its terminal is ready.
    Ready(PaneId),
    /// A terminal ended or gave up connecting.
    Closed(PaneId),
    /// A question only the user can answer.
    Ask(Ask),
    /// The shell moved to another folder.
    Cwd(PaneId, String),
    /// A program in this terminal wants text on the clipboard.
    Copy(PaneId, String),
    Shells(Vec<Shell>),
    Listed { list: u64, turn: u64, path: String, result: Result<Vec<Entry>, String> },
    /// A change in a file list finished: what to select, or what went wrong.
    Did { list: u64, result: Result<Option<String>, String> },
    /// Something was copied into this folder.
    Changed { place: String, dir: String },
    /// Work that has to happen in the window, such as showing a result.
    Run(Box<dyn FnOnce(&mut crate::ui::App) + Send>),
    /// Something to tell the user.
    Notice(String),
}

#[derive(Clone)]
pub struct Bus {
    tx: mpsc::Sender<Msg>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Bus {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> (Bus, mpsc::Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        (Bus { tx, wake: Arc::new(wake) }, rx)
    }
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        self.wake();
    }
    /// Asks the window to draw again.
    pub fn wake(&self) {
        (self.wake)()
    }
}

/// What every background task needs.
pub struct Shared {
    pub rt: tokio::runtime::Handle,
    pub bus: Bus,
    pub data: Data,
    pub known: Mutex<KnownHosts>,
    /// Makes the names of unfinished copies impossible to guess.
    pub salt: u64,
}
