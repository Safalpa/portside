//! Opening a server's file in the user's own editor, and uploading each time it is saved.

use crate::bus::{Msg, Shared};
use crate::files::Fs;
use crate::rpath;
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Notify;

const LIMIT: u64 = 50 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum EditState {
    Opening,
    /// Open in the editor. Holds when it was last uploaded.
    Open(Option<Instant>),
    Uploading,
    /// Someone else changed it on the server; waiting for the user to choose.
    Clash,
    Failed(String),
    Ended,
}

pub struct Edit {
    pub fs: Fs,
    pub remote: String,
    pub local: PathBuf,
    state: Mutex<EditState>,
    /// The choice after a clash: true uploads anyway.
    choice: Mutex<Option<bool>>,
    nudge: Notify,
    shared: Arc<Shared>,
}

pub fn folder() -> PathBuf {
    std::env::temp_dir().join("portside-edit")
}

/// Editors found here, best guess first.
pub fn editors() -> Vec<(String, PathBuf)> {
    let base = |v: &str| std::env::var_os(v).map(PathBuf::from).unwrap_or_default();
    let (local, pf, pf86) = (base("LOCALAPPDATA"), base("ProgramFiles"), base("ProgramFiles(x86)"));
    [
        ("VS Code", local.join(r"Programs\Microsoft VS Code\Code.exe")),
        ("VS Code", pf.join(r"Microsoft VS Code\Code.exe")),
        ("Cursor", local.join(r"Programs\cursor\Cursor.exe")),
        ("Notepad++", pf.join(r"Notepad++\notepad++.exe")),
        ("Notepad++", pf86.join(r"Notepad++\notepad++.exe")),
        ("Sublime Text", pf.join(r"Sublime Text\sublime_text.exe")),
        ("Notepad", base("SystemRoot").join(r"System32\notepad.exe")),
    ]
    .into_iter()
    .filter(|(_, p)| p.is_file())
    .map(|(n, p)| (n.to_owned(), p))
    .collect()
}

/// Always starts an editor, never "opens" the file: Windows would run a `.js` or `.bat`.
pub fn launch(editor: &str, file: &Path) -> Result<()> {
    if cfg!(feature = "drive") {
        return Ok(()); // The scripted test window saves files itself.
    }
    let exe = if editor.is_empty() { editors().into_iter().next().map(|e| e.1) } else { Some(PathBuf::from(editor)) };
    let exe = exe.context("No editor was found. Choose one from the file menu.")?;
    std::process::Command::new(&exe).arg(file).spawn().with_context(|| format!("Can't start {}", exe.display()))?;
    Ok(())
}

impl Edit {
    pub fn open(shared: Arc<Shared>, fs: Fs, remote: String, editor: String) -> Arc<Edit> {
        let mut b = [0u8; 6];
        let _ = getrandom::fill(&mut b);
        let dir: String = b.iter().map(|b| format!("{b:02x}")).collect();
        let e = Arc::new(Edit {
            local: folder().join(dir).join(rpath::windows_name(rpath::name(&remote))),
            fs,
            remote,
            state: Mutex::new(EditState::Opening),
            choice: Mutex::default(),
            nudge: Notify::new(),
            shared: shared.clone(),
        });
        let me = e.clone();
        shared.rt.spawn(async move {
            if let Err(why) = me.run(&editor).await {
                me.shared.bus.send(Msg::Notice(format!("{}: {why}", me.name())));
                me.set(EditState::Failed(why));
            }
        });
        e
    }

    pub fn name(&self) -> &str {
        rpath::name(&self.remote)
    }
    pub fn state(&self) -> EditState {
        self.state.lock().clone()
    }
    fn set(&self, s: EditState) {
        let mut now = self.state.lock();
        if *now != EditState::Ended {
            *now = s;
        }
        drop(now);
        self.shared.bus.wake();
    }
    /// Answers a clash. False keeps the server's version; the local copy stays open.
    pub fn choose(&self, upload: bool) {
        *self.choice.lock() = Some(upload);
        self.nudge.notify_one();
    }
    pub fn end(&self) {
        *self.state.lock() = EditState::Ended;
        self.nudge.notify_one();
        self.clean();
    }
    /// Removes the local copy, unless it holds changes that never reached the server.
    pub fn clean(&self) {
        if !matches!(self.state(), EditState::Uploading | EditState::Clash | EditState::Failed(_))
            && let Some(d) = self.local.parent()
        {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    async fn stamp(&self) -> Result<(u64, u64), String> {
        Ok(self.fs.stat(&self.remote).await?.map_or((0, 0), |e| (e.size, e.mtime)))
    }

    async fn run(&self, editor: &str) -> Result<(), String> {
        let text = |e: std::io::Error| e.to_string();
        let mut seen = self.stamp().await?;
        if seen.0 > LIMIT {
            return Err("This file is too large to edit. Download it instead.".into());
        }
        let bytes = self.fs.read_all(&self.remote, LIMIT).await?;
        std::fs::create_dir_all(self.local.parent().unwrap()).map_err(text)?;
        std::fs::write(&self.local, bytes).map_err(text)?;
        let mut saved = changed(&self.local);
        if !editor.is_empty() || !cfg!(test) {
            launch(editor, &self.local).map_err(|e| e.to_string())?;
        }
        self.set(EditState::Open(None));

        loop {
            let _ = tokio::time::timeout(Duration::from_millis(700), self.nudge.notified()).await;
            if self.state() == EditState::Ended {
                return Ok(());
            }
            let now = changed(&self.local);
            if now.is_none() || now == saved {
                continue;
            }
            // Wait for the editor to finish writing.
            tokio::time::sleep(Duration::from_millis(150)).await;
            if changed(&self.local) != now {
                continue;
            }
            let Ok(bytes) = std::fs::read(&self.local) else { continue };
            self.set(EditState::Uploading);
            match self.upload(&bytes, &mut seen).await {
                Ok(true) => self.set(EditState::Open(Some(Instant::now()))),
                Ok(false) => self.set(EditState::Open(None)),
                Err(why) => {
                    let gone = match self.fs.link() {
                        Some(l) if l.live().is_none() => l.wait_live().await.is_none(),
                        _ => true,
                    };
                    if !gone {
                        continue; // Connected again: `saved` is unchanged, so it uploads now.
                    }
                    self.shared.bus.send(Msg::Notice(format!("{} was not uploaded: {why} Save it again to retry.", self.name())));
                    self.set(EditState::Failed(why));
                }
            }
            saved = now;
        }
    }

    /// False when the user chose to keep the server's version.
    async fn upload(&self, bytes: &[u8], seen: &mut (u64, u64)) -> Result<bool, String> {
        if self.stamp().await? != *seen {
            *self.choice.lock() = None;
            self.set(EditState::Clash);
            let go = loop {
                self.nudge.notified().await;
                if self.state() == EditState::Ended {
                    return Ok(false);
                }
                if let Some(c) = self.choice.lock().take() {
                    break c;
                }
            };
            if !go {
                return Ok(false);
            }
            self.set(EditState::Uploading);
        }
        self.fs.write_all(&self.remote, bytes).await?;
        *seen = self.stamp().await?;
        Ok(true)
    }
}

fn changed(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}
