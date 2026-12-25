//! Terminals on this PC: PowerShell, Command Prompt and WSL.

use crate::term::{Size, Terminal};
use anyhow::Result;
use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

#[derive(Clone, Debug, PartialEq)]
pub struct Shell {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

pub fn on_path(exe: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|d| d.is_absolute()).map(|d| d.join(exe)).find(|p| p.is_file())
}

/// Makes PowerShell say which folder it is in, keeping the user's own prompt.
const FOLLOW: &str = "$__p = $function:prompt; function global:prompt { \"$([char]27)]9;9;$($PWD.ProviderPath)$([char]7)\" + (& $__p) }";

/// The two shells every Windows has.
pub fn builtin(name: &str) -> Option<Shell> {
    let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32");
    let (program, args) = match name {
        "PowerShell" => {
            let exe = on_path("pwsh.exe").unwrap_or_else(|| sys.join("WindowsPowerShell\\v1.0\\powershell.exe"));
            (exe, vec!["-NoLogo".into(), "-NoExit".into(), "-Command".into(), FOLLOW.into()])
        }
        "Command Prompt" => (sys.join("cmd.exe"), vec![]),
        _ => return None,
    };
    Some(Shell { name: name.into(), program, args })
}

/// The shells installed here. Asking WSL takes a moment, so call this off the UI thread.
pub fn shells() -> Vec<Shell> {
    let mut v: Vec<Shell> = ["PowerShell", "Command Prompt"].into_iter().filter_map(builtin).collect();
    let wsl = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\wsl.exe");
    for d in wsl_distros(&wsl) {
        v.push(Shell { name: format!("{d} (WSL)"), program: wsl.clone(), args: vec!["-d".into(), d, "--cd".into(), "~".into()] });
    }
    v
}

fn wsl_distros(wsl: &Path) -> Vec<String> {
    let mut c = std::process::Command::new(wsl);
    c.args(["--list", "--quiet"]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // No console window.
    match c.output() {
        Ok(o) if o.status.success() => parse_distros(&o.stdout),
        _ => vec![],
    }
}

/// `wsl --list` writes UTF-16.
fn parse_distros(out: &[u8]) -> Vec<String> {
    let wide: Vec<u16> = out.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    String::from_utf16_lossy(&wide)
        .lines()
        .map(|l| l.trim_matches(['\u{feff}', '\0', ' ', '\r']).to_owned())
        .filter(|l| !l.is_empty() && !l.starts_with("docker-desktop"))
        .collect()
}

pub struct LocalShell {
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: mpsc::Sender<Vec<u8>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

impl LocalShell {
    /// `changed` runs after output, with any text to put on the clipboard. `ended` runs once.
    pub fn open(
        shell: &Shell,
        cwd: Option<&Path>,
        term: Arc<Mutex<Terminal>>,
        changed: impl Fn(Option<String>) + Send + 'static,
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<LocalShell> {
        // The library behind this would load it, and so run whatever code is in it.
        if std::env::current_exe().is_ok_and(|e| e.with_file_name("conpty.dll").exists()) {
            anyhow::bail!("there is a conpty.dll beside Portside.exe that doesn't belong to it. Delete it and try again.");
        }
        let pair = native_pty_system().openpty(pty_size(term.lock().size()))?;
        let mut cmd = CommandBuilder::new(&shell.program);
        cmd.args(&shell.args);
        cmd.env("COLORTERM", "truecolor");
        // Command Prompt says which folder it is in through its prompt.
        if shell.name == "Command Prompt" {
            cmd.env("PROMPT", "$e]9;9;$P$e\\$P$G");
        }
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        if let Some(d) = cwd.map(Path::to_owned).or(home).filter(|d| d.is_dir()) {
            cmd.cwd(d);
        }
        let mut child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let (input, inputs) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(b) = inputs.recv() {
                if writer.write_all(&b).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        });
        let reply = input.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 32 * 1024];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                let fed = term.lock().feed(&buf[..n]);
                if !fed.reply.is_empty() {
                    let _ = reply.send(fed.reply);
                }
                changed(fed.copy);
            }
        });
        // Windows keeps the output pipe open after the shell exits, so wait for the shell itself.
        std::thread::spawn(move || {
            let _ = child.wait();
            ended();
        });
        Ok(LocalShell { master: Mutex::new(pair.master), input, killer: Mutex::new(killer) })
    }

    pub fn send(&self, bytes: Vec<u8>) {
        let _ = self.input.send(bytes);
    }
    pub fn resize(&self, s: Size) {
        let _ = self.master.lock().resize(pty_size(s));
    }
}

impl Drop for LocalShell {
    fn drop(&mut self) {
        let _ = self.killer.lock().kill();
    }
}

fn pty_size(s: Size) -> PtySize {
    PtySize { rows: s.rows as u16, cols: s.cols as u16, pixel_width: 0, pixel_height: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wsl_names() {
        let raw: Vec<u8> = "Ubuntu\r\ndocker-desktop\r\nDebian\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(parse_distros(&raw), ["Ubuntu", "Debian"]);
        assert!(parse_distros(b"").is_empty());
    }

    #[test]
    fn a_real_command_prompt() {
        let shell = shells().into_iter().find(|s| s.name == "Command Prompt").unwrap();
        let term = Arc::new(Mutex::new(Terminal::new(Size { cols: 100, rows: 30 })));
        let (tx, rx) = mpsc::channel();
        let sh = LocalShell::open(&shell, Some(Path::new("C:\\")), term.clone(), |_| {}, move || tx.send(()).unwrap()).unwrap();
        sh.resize(Size { cols: 90, rows: 25 });
        sh.send(b"echo port%OS%side\r".to_vec());
        let seen = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            let mut t = term.lock();
            t.search("portWindows_NTside");
            t.search_count().1 > 0 || {
                t.search("");
                false
            }
        });
        assert!(seen, "the command ran");
        sh.send(b"exit\r".to_vec());
        rx.recv_timeout(Duration::from_secs(10)).expect("closing is noticed");
    }
}
