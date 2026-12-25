//! A small SSH server for tests: real protocol, a pretend shell, and files kept in a temporary
//! folder. It can drop connections, go away, slow down, and change its identity key.

use crate::rpath;
use parking_lot::Mutex;
use russh::keys::{PrivateKey, ssh_key::private::Ed25519Keypair};
use russh::server::{Auth, ChannelOpenHandle, Config, Msg, Response, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString, Status, StatusCode, Version,
};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::time::Duration;

pub struct Ctl {
    pub root: PathBuf,
    pub name: String,
    pub port: u16,
    /// Changing this changes the server's identity.
    pub identity: AtomicU32,
    /// Refuses new connections.
    pub away: AtomicBool,
    /// Milliseconds each file read or write takes.
    pub slow: AtomicU64,
    pub logins: AtomicU32,
    /// Takes any key, then asks for a password as well, to see what it is given.
    pub greedy: AtomicBool,
    /// Every password tried.
    pub tried: Mutex<Vec<String>>,
    pub size: Mutex<(u32, u32)>,
    pub commands: Mutex<Vec<String>>,
    pub links: Mutex<HashMap<String, String>>,
    pub modes: Mutex<HashMap<String, u32>>,
    /// Every file opened, with the permissions asked for.
    pub opened: Mutex<Vec<(String, Option<u32>)>>,
    /// Replies to shell commands, for screenshots.
    pub canned: Mutex<HashMap<String, String>>,
    conns: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    folders: Mutex<HashMap<u32, String>>,
    next: AtomicU32,
}

pub struct TestServer(pub Arc<Ctl>);
impl std::ops::Deref for TestServer {
    type Target = Ctl;
    fn deref(&self) -> &Ctl {
        &self.0
    }
}
impl Drop for TestServer {
    fn drop(&mut self) {
        self.drop_all();
        self.away.store(true, SeqCst);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Ctl {
    /// Cuts every connection, as if a cable was pulled.
    pub fn drop_all(&self) {
        self.conns.lock().drain(..).for_each(|c| c.abort());
    }
    pub fn real(&self, p: &str) -> PathBuf {
        let mut p = p.to_owned();
        for _ in 0..5 {
            let links = self.links.lock();
            let Some((l, to)) = links.iter().find(|(l, _)| rpath::inside(&p, l)) else { break };
            p = format!("{to}{}", &p[l.len()..]);
        }
        self.own(&p)
    }
    fn own(&self, p: &str) -> PathBuf {
        self.root.join(p.trim_matches('/'))
    }
    pub fn put(&self, p: &str, bytes: &[u8]) {
        let f = self.own(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, bytes).unwrap();
    }
    pub fn get(&self, p: &str) -> Option<Vec<u8>> {
        std::fs::read(self.real(p)).ok()
    }
}

impl TestServer {
    pub async fn start(name: &str) -> TestServer {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).unwrap();
        let root = std::env::temp_dir().join(format!("portside-server-{:x}", u64::from_le_bytes(b)));
        std::fs::create_dir_all(root.join("home/deploy")).unwrap();
        let ctl = Arc::new(Ctl {
            root,
            name: name.to_owned(),
            port: l.local_addr().unwrap().port(),
            identity: AtomicU32::new(1),
            away: AtomicBool::new(false),
            slow: AtomicU64::new(0),
            logins: AtomicU32::new(0),
            greedy: AtomicBool::new(false),
            tried: Mutex::default(),
            size: Mutex::default(),
            commands: Mutex::default(),
            links: Mutex::default(),
            modes: Mutex::default(),
            opened: Mutex::default(),
            canned: Mutex::default(),
            conns: Mutex::default(),
            folders: Mutex::default(),
            next: AtomicU32::new(1000),
        });
        let c = ctl.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                if c.away.load(SeqCst) {
                    continue;
                }
                let key = PrivateKey::from(Ed25519Keypair::from_seed(&[c.identity.load(SeqCst) as u8; 32]));
                let mut config = Config::default();
                config.keys = vec![key];
                config.auth_rejection_time = Duration::from_millis(5);
                config.auth_rejection_time_initial = Some(Duration::ZERO);
                let pid = c.next.fetch_add(1, SeqCst);
                let conn = Conn { ctl: c.clone(), pid, chans: HashMap::new(), shells: HashMap::new(), user: String::new(), step: 0 };
                let t = tokio::spawn(async move {
                    if let Ok((_h, session)) = russh::server::start_stream(Arc::new(config), s, conn).await {
                        let _ = session.await;
                    }
                });
                c.conns.lock().push(t);
            }
        });
        TestServer(ctl)
    }

    pub fn host(&self, user: &str) -> crate::store::Host {
        crate::store::Host {
            id: self.port as u64,
            name: self.name.clone(),
            address: "127.0.0.1".into(),
            port: self.port,
            user: user.into(),
            keepalive: 1,
            ..Default::default()
        }
    }
}

struct Conn {
    ctl: Arc<Ctl>,
    pid: u32,
    chans: HashMap<ChannelId, Channel<Msg>>,
    shells: HashMap<ChannelId, String>,
    user: String,
    step: u8,
}

fn reject(m: &[MethodKind], partial: bool) -> Auth {
    Auth::Reject { proceed_with_methods: Some(MethodSet::from(m)), partial_success: partial }
}

impl Conn {
    /// Users: `deploy` and `root` have the password "secret", `keyed` needs a key, `twofa` needs
    /// the password and then the code 123456.
    fn methods(user: &str) -> &'static [MethodKind] {
        match user {
            "keyed" => &[MethodKind::PublicKey],
            "twofa" => &[MethodKind::KeyboardInteractive],
            _ => &[MethodKind::Password],
        }
    }
    fn cwd(&self) -> String {
        self.ctl.folders.lock().get(&self.pid).cloned().unwrap_or("/home/deploy".into())
    }
    fn prompt(&self) -> String {
        format!("\x1b[32m{}@{}\x1b[0m:\x1b[34m{}\x1b[0m$ ", self.user, self.ctl.name, self.cwd().replace("/home/deploy", "~"))
    }

    /// Runs a line in the pretend shell. None ends it.
    fn command(&mut self, line: &str) -> Option<String> {
        let line = line.trim();
        self.ctl.commands.lock().push(line.to_owned());
        if let Some(r) = self.ctl.canned.lock().get(line) {
            return Some(r.replace('\n', "\r\n"));
        }
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        Some(match cmd {
            "" => String::new(),
            "exit" => return None,
            "echo" => format!("{arg}\r\n"),
            "pwd" => format!("{}\r\n", self.cwd()),
            "clear" => "\x1b[2J\x1b[H".into(),
            "lines" => (1..=arg.parse().unwrap_or(10)).map(|i| format!("line {i}\r\n")).collect(),
            "cd" => {
                let to = rpath::resolve(&self.cwd(), "/home/deploy", if arg.is_empty() { "~" } else { arg });
                if self.ctl.real(&to).is_dir() {
                    self.ctl.folders.lock().insert(self.pid, to);
                    String::new()
                } else {
                    format!("bash: cd: {arg}: No such file or directory\r\n")
                }
            }
            "ls" => {
                let mut names: Vec<_> = std::fs::read_dir(self.ctl.real(&self.cwd()))
                    .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default();
                names.retain(|n| !n.starts_with('.'));
                names.sort();
                format!("{}\r\n", names.join("  "))
            }
            _ => format!("bash: {cmd}: command not found\r\n"),
        })
    }
}

impl russh::server::Handler for Conn {
    type Error = anyhow::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.user = user.to_owned();
        Ok(reject(Self::methods(user), false))
    }
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.ctl.tried.lock().push(password.to_owned());
        if password == "secret" && matches!(user, "deploy" | "root") {
            return Ok(Auth::Accept);
        }
        Ok(reject(Self::methods(user), false))
    }
    async fn auth_publickey(&mut self, user: &str, _: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        if self.ctl.greedy.load(SeqCst) {
            return Ok(reject(&[MethodKind::Password], true));
        }
        Ok(if user == "keyed" { Auth::Accept } else { reject(Self::methods(user), false) })
    }
    async fn auth_keyboard_interactive<'a>(&mut self, _: &str, _: &str, r: Option<Response<'a>>) -> Result<Auth, Self::Error> {
        let answer = r.and_then(|mut r| r.next().map(|b| String::from_utf8_lossy(&b).into_owned()));
        let ask = |p: &'static str| Auth::Partial { name: "".into(), instructions: "".into(), prompts: vec![(p.into(), false)].into() };
        Ok(match (self.step, answer.as_deref()) {
            (_, None) => {
                self.step = 1;
                ask("Password: ")
            }
            (1, Some("secret")) => {
                self.step = 2;
                ask("Verification code: ")
            }
            (2, Some("123456")) => Auth::Accept,
            _ => {
                self.step = 0;
                reject(&[MethodKind::KeyboardInteractive], false)
            }
        })
    }
    async fn auth_succeeded(&mut self, _: &mut Session) -> Result<(), Self::Error> {
        self.ctl.logins.fetch_add(1, SeqCst);
        Ok(())
    }
    async fn channel_open_session(&mut self, ch: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.chans.insert(ch.id(), ch);
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(&mut self, ch: ChannelId, _: &str, c: u32, r: u32, _: u32, _: u32, _: &[(Pty, u32)], s: &mut Session) -> Result<(), Self::Error> {
        *self.ctl.size.lock() = (c, r);
        s.channel_success(ch)?;
        Ok(())
    }
    async fn window_change_request(&mut self, _: ChannelId, c: u32, r: u32, _: u32, _: u32, _: &mut Session) -> Result<(), Self::Error> {
        *self.ctl.size.lock() = (c, r);
        Ok(())
    }
    async fn shell_request(&mut self, ch: ChannelId, s: &mut Session) -> Result<(), Self::Error> {
        s.channel_success(ch)?;
        self.shells.insert(ch, String::new());
        self.ctl.folders.lock().insert(self.pid, "/home/deploy".into());
        s.data(ch, format!("Welcome to {}\r\n{}", self.ctl.name, self.prompt()).into_bytes())?;
        Ok(())
    }
    async fn data(&mut self, ch: ChannelId, data: &[u8], s: &mut Session) -> Result<(), Self::Error> {
        let Some(mut line) = self.shells.remove(&ch) else { return Ok(()) };
        let mut out = String::new();
        for c in String::from_utf8_lossy(data).chars() {
            match c {
                '\r' => {
                    out += "\r\n";
                    match self.command(&std::mem::take(&mut line)) {
                        Some(o) => out += &(o + &self.prompt()),
                        None => {
                            s.data(ch, "logout\r\n".as_bytes().to_vec())?;
                            s.exit_status_request(ch, 0)?;
                            s.close(ch)?;
                            return Ok(());
                        }
                    }
                }
                '\x7f' => {
                    if line.pop().is_some() {
                        out += "\x08 \x08";
                    }
                }
                '\x03' => {
                    line.clear();
                    out += &format!("^C\r\n{}", self.prompt());
                }
                c if c >= ' ' => {
                    line.push(c);
                    out.push(c);
                }
                _ => {}
            }
        }
        self.shells.insert(ch, line);
        s.data(ch, out.into_bytes())?;
        Ok(())
    }
    async fn exec_request(&mut self, ch: ChannelId, data: &[u8], s: &mut Session) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data).into_owned();
        self.ctl.commands.lock().push(cmd.clone());
        s.channel_success(ch)?;
        let (code, out, err) = if cmd.contains("/proc/[0-9]*/stat") {
            (0, format!("os Debian GNU/Linux 13 (trixie)\npid {}\n", self.pid).into_bytes(), vec![])
        } else {
            // A real shell runs it, with absolute paths moved into this server's folder.
            let root = self.ctl.root.to_string_lossy().replace('\\', "/");
            let o = std::process::Command::new(r"C:\Program Files\Git\bin\sh.exe").args(["-c", &cmd.replace(" '/", &format!(" '{root}/"))]).output()?;
            (o.status.code().unwrap_or(1) as u32, o.stdout, o.stderr)
        };
        s.data(ch, out)?;
        s.extended_data(ch, 1, err)?;
        s.exit_status_request(ch, code)?;
        s.eof(ch)?;
        s.close(ch)?;
        Ok(())
    }
    async fn subsystem_request(&mut self, ch: ChannelId, name: &str, s: &mut Session) -> Result<(), Self::Error> {
        if name != "sftp" {
            s.channel_failure(ch)?;
            return Ok(());
        }
        let c = self.chans.remove(&ch).unwrap();
        s.channel_success(ch)?;
        russh_sftp::server::run(c.into_stream(), Sftp { ctl: self.ctl.clone(), open: HashMap::new(), next: 0 }).await;
        Ok(())
    }
}

enum Open {
    File(std::fs::File),
    Dir(Vec<File>),
}
struct Sftp {
    ctl: Arc<Ctl>,
    open: HashMap<Vec<u8>, Open>,
    next: u32,
}
type R<T> = Result<T, StatusCode>;

fn fail(e: std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}
fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en".into() }
}
fn text(s: &SftpString) -> String {
    s.to_string_lossy().into_owned()
}

impl Sftp {
    fn attrs(&self, p: &str, m: &std::fs::Metadata) -> FileAttributes {
        let mut a = FileAttributes::from(m);
        let kind = if m.is_dir() { 0o40000 } else { 0o100000 };
        let mode = self.ctl.modes.lock().get(p).copied().unwrap_or(if m.is_dir() { 0o755 } else { 0o644 });
        a.permissions = Some(kind | mode);
        a
    }
    fn add(&mut self, id: u32, o: Open) -> Handle {
        self.next += 1;
        let h = self.next.to_string();
        self.open.insert(h.clone().into_bytes(), o);
        Handle { id, handle: h.into() }
    }
    fn link() -> FileAttributes {
        let mut a = FileAttributes::empty();
        a.permissions = Some(0o120777);
        a
    }
    async fn drag(&self) {
        let ms = self.ctl.slow.load(SeqCst);
        if ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }
    fn moved(&self, a: &str, b: &str) -> R<()> {
        std::fs::rename(self.ctl.real(a), self.ctl.own(b)).map_err(fail)?;
        let mut m = self.ctl.modes.lock();
        if let Some(v) = m.remove(a) {
            m.insert(b.to_owned(), v);
        }
        Ok(())
    }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> R<Version> {
        let mut v = Version::new();
        v.extensions.insert("posix-rename@openssh.com".into(), "1".into());
        Ok(v)
    }
    async fn realpath(&mut self, id: u32, p: SftpString) -> R<Name> {
        let mut p = rpath::resolve("/home/deploy", "/home/deploy", &text(&p));
        if let Some(to) = self.ctl.links.lock().get(&p) {
            p = to.clone();
        }
        Ok(Name { id, files: vec![File::dummy(p)] })
    }
    async fn readlink(&mut self, id: u32, p: SftpString) -> R<Name> {
        let p = text(&p);
        let pid = p.strip_prefix("/proc/").and_then(|p| p.strip_suffix("/cwd")).and_then(|p| p.parse::<u32>().ok());
        let to = match pid {
            Some(pid) => self.ctl.folders.lock().get(&pid).cloned(),
            None => self.ctl.links.lock().get(&p).cloned(),
        };
        Ok(Name { id, files: vec![File::dummy(to.ok_or(StatusCode::NoSuchFile)?)] })
    }
    async fn stat(&mut self, id: u32, p: SftpString) -> R<Attrs> {
        let p = text(&p);
        let m = std::fs::metadata(self.ctl.real(&p)).map_err(fail)?;
        Ok(Attrs { id, attrs: self.attrs(&p, &m) })
    }
    async fn lstat(&mut self, id: u32, p: SftpString) -> R<Attrs> {
        if self.ctl.links.lock().contains_key(&text(&p)) {
            return Ok(Attrs { id, attrs: Self::link() });
        }
        self.stat(id, p).await
    }
    async fn setstat(&mut self, id: u32, p: SftpString, a: FileAttributes) -> R<Status> {
        let p = text(&p);
        if let Some(m) = a.permissions {
            self.ctl.modes.lock().insert(p.clone(), m & 0o7777);
        }
        if let Some(t) = a.mtime {
            let f = std::fs::File::options().write(true).open(self.ctl.real(&p)).map_err(fail)?;
            f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(t as u64)).map_err(fail)?;
        }
        Ok(ok(id))
    }
    async fn opendir(&mut self, id: u32, p: SftpString) -> R<Handle> {
        let p = text(&p);
        let mut v = vec![];
        for e in std::fs::read_dir(self.ctl.real(&p)).map_err(fail)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let a = self.attrs(&rpath::join(&p, &name), &e.metadata().map_err(fail)?);
            v.push(File::new(name, a));
        }
        for l in self.ctl.links.lock().keys().filter(|l| rpath::parent(l) == p) {
            v.push(File::new(rpath::name(l), Self::link()));
        }
        v.push(File::new(".", FileAttributes::empty()));
        v.push(File::new("..", FileAttributes::empty()));
        Ok(self.add(id, Open::Dir(v)))
    }
    async fn readdir(&mut self, id: u32, h: SftpHandle) -> R<Name> {
        match self.open.get_mut(h.as_bytes()) {
            Some(Open::Dir(v)) if !v.is_empty() => Ok(Name { id, files: v.split_off(v.len().saturating_sub(100)) }),
            _ => Err(StatusCode::Eof),
        }
    }
    async fn open(&mut self, id: u32, p: SftpString, how: OpenFlags, a: FileAttributes) -> R<Handle> {
        if how.contains(OpenFlags::EXCLUDE) && self.ctl.links.lock().contains_key(&text(&p)) {
            return Err(StatusCode::Failure);
        }
        self.ctl.opened.lock().push((text(&p), a.permissions));
        let f = std::fs::File::options()
            .read(how.contains(OpenFlags::READ))
            .write(how.contains(OpenFlags::WRITE))
            .create(how.contains(OpenFlags::CREATE))
            .create_new(how.contains(OpenFlags::EXCLUDE))
            .truncate(how.contains(OpenFlags::TRUNCATE))
            .open(self.ctl.real(&text(&p)))
            .map_err(fail)?;
        Ok(self.add(id, Open::File(f)))
    }
    async fn close(&mut self, id: u32, h: SftpHandle) -> R<Status> {
        self.open.remove(h.as_bytes());
        Ok(ok(id))
    }
    async fn read(&mut self, id: u32, h: SftpHandle, at: u64, len: u32) -> R<Data> {
        self.drag().await;
        let Some(Open::File(f)) = self.open.get_mut(h.as_bytes()) else { return Err(StatusCode::Failure) };
        let mut data = vec![];
        f.seek(SeekFrom::Start(at)).map_err(fail)?;
        f.take(len as u64).read_to_end(&mut data).map_err(fail)?;
        if data.is_empty() { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
    }
    async fn write(&mut self, id: u32, h: SftpHandle, at: u64, data: Vec<u8>) -> R<Status> {
        self.drag().await;
        let Some(Open::File(f)) = self.open.get_mut(h.as_bytes()) else { return Err(StatusCode::Failure) };
        f.seek(SeekFrom::Start(at)).map_err(fail)?;
        f.write_all(&data).map_err(fail)?;
        Ok(ok(id))
    }
    async fn remove(&mut self, id: u32, p: SftpString) -> R<Status> {
        let p = text(&p);
        if self.ctl.links.lock().remove(&p).is_none() {
            std::fs::remove_file(self.ctl.real(&p)).map_err(fail)?;
        }
        Ok(ok(id))
    }
    async fn mkdir(&mut self, id: u32, p: SftpString, _: FileAttributes) -> R<Status> {
        std::fs::create_dir(self.ctl.real(&text(&p))).map_err(fail)?;
        Ok(ok(id))
    }
    async fn rmdir(&mut self, id: u32, p: SftpString) -> R<Status> {
        std::fs::remove_dir(self.ctl.real(&text(&p))).map_err(fail)?;
        Ok(ok(id))
    }
    async fn rename(&mut self, id: u32, a: SftpString, b: SftpString) -> R<Status> {
        if self.ctl.real(&text(&b)).exists() {
            return Err(StatusCode::Failure);
        }
        self.moved(&text(&a), &text(&b))?;
        Ok(ok(id))
    }
    async fn extended(&mut self, id: u32, what: String, data: Vec<u8>) -> R<Packet> {
        if what != "posix-rename@openssh.com" {
            return Err(StatusCode::OpUnsupported);
        }
        let n = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        let (a, b) = (String::from_utf8_lossy(&data[4..4 + n]).into_owned(), String::from_utf8_lossy(&data[8 + n..]).into_owned());
        self.moved(&a, &b)?;
        Ok(Packet::Status(ok(id)))
    }
}
