//! A connection to one server: login, the terminal, reconnecting, and files on the same line.

use crate::bus::{Msg, Shared};
use crate::rpath;
use crate::store::{Auth, Host, Known};
use crate::term::{Size, Terminal};
use parking_lot::Mutex;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse as Interactive};
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect, MethodKind, MethodSet};
use russh_sftp::client::SftpSession;
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, OnceCell, mpsc, oneshot, watch};
use zeroize::Zeroizing;

use crate::layout::PaneId;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Connecting,
    Ready,
    /// Dropped; trying again at this time.
    Lost { why: String, retry: Instant },
    /// Over until the user connects again.
    Closed { why: String },
}

/// A question for the user. Dropping `reply` cancels the login.
pub struct Ask {
    pub pane: PaneId,
    pub host: Host,
    pub kind: AskKind,
    pub reply: oneshot::Sender<Vec<Zeroizing<String>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AskKind {
    /// First time here. Any reply trusts the key.
    NewKey { kind: String, print: String },
    /// Not the key seen before. Any reply trusts the new one.
    ChangedKey { kind: String, old: String, new: String },
    /// `note` says why it is asked, for example after a wrong try.
    Password { note: Option<String> },
    Passphrase { path: String, note: Option<String> },
    /// The server's own questions, such as a one-time code. True means the answer may be shown.
    Questions { title: String, text: String, prompts: Vec<(String, bool)> },
}

impl AskKind {
    /// Whether the saved secret may answer this by itself. With a key file the saved secret is its
    /// passphrase, so a server that also asks for a password must never get it.
    pub fn takes_saved(&self, auth: Auth) -> bool {
        match self {
            AskKind::Password { note: None } => auth == Auth::Password,
            AskKind::Passphrase { note: None, .. } => auth == Auth::Key,
            _ => false,
        }
    }
}

enum Cmd {
    Input(Vec<u8>),
    Resize,
    Retry,
    /// The terminal was closed but a file list still uses the connection.
    FilesOnly,
    Quit,
}

/// Runs in the user's shell, whatever it is. Prints the system's name and the process id of
/// this connection's login shell, whose current folder is then read without typing anything.
const PROBE: &str = r#"exec sh -c 'u=$(uname -s 2>/dev/null); [ -r /etc/os-release ] && . /etc/os-release; echo "os ${PRETTY_NAME:-$u}"; for f in /proc/[0-9]*/stat; do l=; read -r l 2>/dev/null <"$f" || continue; p=${f#/proc/}; r=${l##*) }; set -- $r; if [ "$2" = "$PPID" ] && [ "$5" != 0 ]; then echo "pid ${p%/stat}"; fi; done; true'"#;

const MAX_OUTPUT: usize = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    /// A POSIX shell answered, so `cp` and `rm` can be used.
    pub posix: bool,
    pub system: String,
    pub shell_pid: Option<u32>,
}

fn read_probe(out: &str) -> Probe {
    let mut p = Probe::default();
    for l in out.lines() {
        if let Some(os) = l.strip_prefix("os ") {
            p.posix = true;
            p.system = os.trim().chars().take(80).collect();
        } else if let Some(pid) = l.strip_prefix("pid ") {
            p.shell_pid = pid.trim().parse().ok();
        }
    }
    p
}

/// A connection that is up right now.
pub struct Live {
    handle: client::Handle<Client>,
    sftp: OnceCell<Arc<SftpSession>>,
    probe: OnceCell<Probe>,
    home: OnceCell<String>,
}

impl Live {
    pub fn up(&self) -> bool {
        !self.handle.is_closed()
    }

    pub async fn sftp(&self) -> Result<Arc<SftpSession>, String> {
        self.sftp
            .get_or_try_init(|| async {
                let ch = self.handle.channel_open_session().await.map_err(|e| explain(&e))?;
                ch.request_subsystem(true, "sftp").await.map_err(|e| explain(&e))?;
                // Slow links can need a while to take what is already on its way.
                let cfg = russh_sftp::client::Config { request_timeout_secs: 120, ..Default::default() };
                let s = tokio::time::timeout(Duration::from_secs(20), SftpSession::new_with_config(ch.into_stream(), cfg)).await;
                match s {
                    Ok(Ok(s)) => Ok(Arc::new(s)),
                    _ => Err("This server doesn't offer file access (SFTP).".to_owned()),
                }
            })
            .await
            .cloned()
    }

    pub async fn home(&self) -> Result<String, String> {
        self.home
            .get_or_try_init(|| async {
                let p = self.sftp().await?.canonicalize(".").await.map_err(|e| crate::files::sftp_error(&e))?;
                Ok(p.to_string_lossy().into_owned())
            })
            .await
            .cloned()
    }

    /// Runs a command without a terminal. Gives its exit code, output and error text.
    pub async fn exec(&self, cmd: &str) -> Result<(u32, String, String), String> {
        let mut ch = self.handle.channel_open_session().await.map_err(|e| explain(&e))?;
        ch.exec(true, cmd).await.map_err(|e| explain(&e))?;
        let (mut code, mut out, mut err) = (None, vec![], vec![]);
        while let Some(m) = ch.wait().await {
            match m {
                // The rest is dropped, so a server can't fill the memory.
                ChannelMsg::Data { data } if out.len() < MAX_OUTPUT => out.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, .. } if err.len() < MAX_OUTPUT => err.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                ChannelMsg::Failure => return Err("The server doesn't allow running commands.".into()),
                _ => {}
            }
        }
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        Ok((code.ok_or("The connection was lost.")?, text(out), text(err)))
    }

    pub async fn probe(&self) -> &Probe {
        self.probe
            .get_or_init(|| async {
                match tokio::time::timeout(Duration::from_secs(10), self.exec(PROBE)).await {
                    Ok(Ok((_, out, _))) => read_probe(&out),
                    _ => Probe::default(),
                }
            })
            .await
    }
}

/// One terminal's connection. It ends when the last owner lets go.
pub struct Link(Arc<Inner>);

pub struct Inner {
    pub pane: PaneId,
    pub host: Host,
    tmux: Option<String>,
    shared: Arc<Shared>,
    term: Arc<Mutex<Terminal>>,
    state: Mutex<State>,
    live: watch::Sender<Option<Arc<Live>>>,
    cmd: mpsc::UnboundedSender<Cmd>,
    cwd: Mutex<Option<String>>,
    system: Mutex<String>,
    /// The password or passphrase that worked, so a reconnect doesn't ask again.
    secret: Mutex<Option<Zeroizing<String>>>,
    asking: AtomicBool,
    files_only: AtomicBool,
}

impl std::ops::Deref for Link {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.0.cmd.send(Cmd::Quit);
    }
}

impl Link {
    /// Starts connecting in the background. `slot` tells apart terminals on the same host for tmux.
    pub fn open(shared: Arc<Shared>, pane: PaneId, host: Host, slot: u32, term: Arc<Mutex<Terminal>>) -> Arc<Link> {
        let (cmd, rx) = mpsc::unbounded_channel();
        let tmux = host.tmux.then(|| {
            let name: String = host.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            format!("portside-{name}-{slot}")
        });
        let inner = Arc::new(Inner {
            pane,
            host,
            tmux,
            term,
            state: Mutex::new(State::Connecting),
            live: watch::Sender::new(None),
            cmd,
            cwd: Mutex::default(),
            system: Mutex::default(),
            secret: Mutex::default(),
            asking: AtomicBool::new(false),
            files_only: AtomicBool::new(false),
            shared: shared.clone(),
        });
        shared.rt.spawn(run(inner.clone(), rx));
        Arc::new(Link(inner))
    }
}

impl Inner {
    pub fn state(&self) -> State {
        self.state.lock().clone()
    }
    pub fn send(&self, bytes: Vec<u8>) {
        let _ = self.cmd.send(Cmd::Input(bytes));
    }
    /// The terminal's size changed; the server is told the new one.
    pub fn resized(&self) {
        let _ = self.cmd.send(Cmd::Resize);
    }
    pub fn retry(&self) {
        let _ = self.cmd.send(Cmd::Retry);
    }
    pub fn close_terminal(&self) {
        self.files_only.store(true, Relaxed);
        let _ = self.cmd.send(Cmd::FilesOnly);
    }
    pub fn live(&self) -> Option<Arc<Live>> {
        self.live.borrow().clone().filter(|l| l.up())
    }
    /// Waits until connected. None when it has given up.
    pub async fn wait_live(&self) -> Option<Arc<Live>> {
        let mut rx = self.live.subscribe();
        loop {
            if let Some(l) = self.live() {
                return Some(l);
            }
            if matches!(self.state(), State::Closed { .. }) {
                return None;
            }
            // Also look again now and then: giving up doesn't change `live`.
            let _ = tokio::time::timeout(Duration::from_millis(500), rx.changed()).await;
        }
    }
    pub fn cwd(&self) -> Option<String> {
        self.cwd.lock().clone()
    }
    pub fn system(&self) -> String {
        self.system.lock().clone()
    }

    fn set(&self, s: State) {
        *self.state.lock() = s;
        self.shared.bus.wake();
    }
    fn set_cwd(&self, dir: String) {
        let mut c = self.cwd.lock();
        if c.as_ref() != Some(&dir) {
            *c = Some(dir.clone());
            drop(c);
            self.shared.bus.send(Msg::Cwd(self.pane, dir));
        }
    }
    async fn ask(&self, kind: AskKind) -> Result<Vec<Zeroizing<String>>, Fail> {
        let (reply, answer) = oneshot::channel();
        self.asking.store(true, Relaxed);
        self.shared.bus.send(Msg::Ask(Ask { pane: self.pane, host: self.host.clone(), kind, reply }));
        let a = answer.await;
        self.asking.store(false, Relaxed);
        a.map_err(|_| Fail::Stop("Login cancelled.".into()))
    }
    fn address(&self) -> String {
        format!("{}:{}", self.host.address, self.host.port)
    }
}

enum Fail {
    /// Trying again would not help, or could lock the account.
    Stop(String),
    Retry(String),
}
impl From<russh::Error> for Fail {
    fn from(e: russh::Error) -> Fail {
        match e {
            russh::Error::UnknownKey => Fail::Stop("The server's identity was not trusted.".into()),
            russh::Error::NoCommonAlgo { .. } => Fail::Stop(explain(&e)),
            e => Fail::Retry(explain(&e)),
        }
    }
}

fn explain(e: &russh::Error) -> String {
    use std::io::ErrorKind as K;
    match e {
        russh::Error::IO(e) => match e.kind() {
            K::ConnectionRefused => "The server refused the connection. Check that SSH is running and the port is right.".into(),
            K::TimedOut => "The server didn't answer.".into(),
            K::ConnectionReset | K::ConnectionAborted | K::UnexpectedEof | K::BrokenPipe => "The connection was lost.".into(),
            K::HostUnreachable | K::NetworkUnreachable => "The server can't be reached. Check your network or VPN.".into(),
            _ if matches!(e.raw_os_error(), Some(11001..=11004)) => "No server has that name. Check the address.".into(),
            _ => e.to_string(),
        },
        russh::Error::KeepaliveTimeout | russh::Error::InactivityTimeout | russh::Error::ConnectionTimeout => {
            "The server stopped answering.".into()
        }
        russh::Error::Disconnect | russh::Error::HUP | russh::Error::SendError => "The connection was lost.".into(),
        russh::Error::NoCommonAlgo { .. } => "The server only offers encryption that is no longer considered safe.".into(),
        e => e.to_string(),
    }
}

pub struct Client(Arc<Inner>);

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, russh::Error> {
        let me = &self.0;
        let key = key.public_key();
        let (kind, print) = (key.algorithm().to_string(), key.fingerprint(HashAlg::Sha256).to_string());
        let seen = me.shared.known.lock().check(&me.address(), &kind, &print);
        let ask = match seen {
            Known::Same => return Ok(true),
            Known::New => AskKind::NewKey { kind: kind.clone(), print: print.clone() },
            Known::Changed(old) => AskKind::ChangedKey { kind: kind.clone(), old, new: print.clone() },
        };
        if me.ask(ask).await.is_err() {
            return Ok(false);
        }
        let mut known = me.shared.known.lock();
        known.trust(&me.address(), &kind, &print);
        if let Err(e) = me.shared.data.save("known_hosts.json", &*known) {
            me.shared.bus.send(Msg::Notice(e.to_string()));
        }
        Ok(true)
    }
}

/// Runs `f`, but not for longer than 20 seconds of actual waiting for the server.
/// Time the user spends reading a question doesn't count.
async fn patiently<T>(me: &Inner, f: impl Future<Output = T>) -> Result<T, Fail> {
    tokio::pin!(f);
    let mut waited = 0;
    loop {
        tokio::select! {
            r = &mut f => return Ok(r),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                waited = if me.asking.load(Relaxed) { 0 } else { waited + 1 };
                if waited >= 20 {
                    return Err(Fail::Retry("The server didn't answer.".into()));
                }
            }
        }
    }
}

async fn connect(me: &Arc<Inner>) -> Result<Arc<Live>, Fail> {
    let mut preferred = russh::Preferred::default();
    // Like OpenSSH, don't accept an identity proved with the broken SHA-1.
    preferred.key = preferred.key.iter().filter(|a| !matches!(a, Algorithm::Rsa { hash: None })).cloned().collect::<Vec<_>>().into();
    // Ask for the kind of key already known, so a server gaining another kind raises no alarm.
    if let Some(kind) = me.shared.known.lock().kind(&me.address())
        && let Some(i) = preferred.key.iter().position(|a| same_key_kind(a, &kind))
    {
        let mut keys = preferred.key.to_vec();
        keys[..=i].rotate_right(1);
        preferred.key = Cow::Owned(keys);
    }
    let every = me.host.keepalive;
    let mut config = client::Config::default();
    config.keepalive_interval = (every > 0).then(|| Duration::from_secs(every as u64));
    config.keepalive_max = 3;
    config.nodelay = true;
    config.preferred = preferred;
    let to = (me.host.address.as_str(), me.host.port);
    let handle = patiently(me, client::connect(Arc::new(config), to, Client(me.clone()))).await??;
    let mut live = Live { handle, sftp: OnceCell::new(), probe: OnceCell::new(), home: OnceCell::new() };
    patiently(me, login(&mut live.handle, me)).await??;
    Ok(Arc::new(live))
}

fn same_key_kind(a: &Algorithm, kind: &str) -> bool {
    a.to_string() == kind || (matches!(a, Algorithm::Rsa { .. }) && kind.contains("rsa"))
}

type Handle = client::Handle<Client>;

/// What a login attempt left to do.
enum Step {
    In,
    Left { methods: MethodSet, partial: bool },
}
impl From<AuthResult> for Step {
    fn from(r: AuthResult) -> Step {
        match r {
            AuthResult::Success => Step::In,
            AuthResult::Failure { remaining_methods, partial_success } => Step::Left { methods: remaining_methods, partial: partial_success },
        }
    }
}

async fn login(h: &mut Handle, me: &Inner) -> Result<(), Fail> {
    let user = me.host.user.clone();
    let Step::Left { mut methods, .. } = h.authenticate_none(&user).await?.into() else { return Ok(()) };
    let mut note = None;

    if me.host.auth == Auth::Key {
        let key = load_key(me).await?;
        if !methods.contains(&MethodKind::PublicKey) {
            return Err(Fail::Stop("This server doesn't accept key files.".into()));
        }
        let hash = if key.algorithm().is_rsa() { h.best_supported_rsa_hash().await?.flatten() } else { None };
        match h.authenticate_publickey(&user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await?.into() {
            Step::In => return Ok(()),
            Step::Left { methods: m, partial } => {
                methods = m;
                if !partial {
                    note = Some("The server didn't accept your key file.".to_owned());
                }
            }
        }
    }

    // The saved secret is a passphrase when a key is used, so it must never go to the server.
    let mut saved = (me.host.auth != Auth::Key).then(|| me.secret.lock().clone()).flatten();
    for _ in 0..3 {
        let step = if methods.contains(&MethodKind::KeyboardInteractive) {
            answer_questions(h, me, &mut saved, &note).await?
        } else if methods.contains(&MethodKind::Password) {
            let pw = password(me, &mut saved, &note).await?;
            let r: Step = h.authenticate_password(&user, pw.as_str()).await?.into();
            if !matches!(r, Step::Left { partial: false, .. }) {
                keep_password(me, pw);
            }
            r
        } else {
            break;
        };
        match step {
            Step::In => return Ok(()),
            Step::Left { methods: m, partial } => {
                methods = m;
                note = (!partial).then(|| "That was not accepted. Try again.".to_owned());
            }
        }
    }
    *me.secret.lock() = None;
    Err(Fail::Stop(match note {
        Some(n) if n.starts_with("The server didn't") => n,
        _ if me.host.auth != Auth::Key && !methods.contains(&MethodKind::Password) && !methods.contains(&MethodKind::KeyboardInteractive) => {
            "This server doesn't accept passwords. Edit the host and choose a key file.".into()
        }
        _ => "The server didn't accept the login.".into(),
    }))
}

fn keep_password(me: &Inner, pw: Zeroizing<String>) {
    if me.host.auth != Auth::Key {
        *me.secret.lock() = Some(pw);
    }
}

/// The password from the last good login, or asks. A saved one is used once only.
async fn password(me: &Inner, saved: &mut Option<Zeroizing<String>>, note: &Option<String>) -> Result<Zeroizing<String>, Fail> {
    if let Some(p) = saved.take() {
        return Ok(p);
    }
    let mut a = me.ask(AskKind::Password { note: note.clone() }).await?;
    a.pop().ok_or_else(|| Fail::Stop("Login cancelled.".into()))
}

async fn answer_questions(h: &mut Handle, me: &Inner, saved: &mut Option<Zeroizing<String>>, note: &Option<String>) -> Result<Step, Fail> {
    let mut r = h.authenticate_keyboard_interactive_start(me.host.user.clone(), None::<String>).await?;
    let mut used = None;
    loop {
        match r {
            Interactive::Success => {
                if let Some(p) = used {
                    keep_password(me, p);
                }
                return Ok(Step::In);
            }
            Interactive::Failure { remaining_methods, partial_success } => {
                if partial_success && let Some(p) = used {
                    keep_password(me, p);
                }
                return Ok(Step::Left { methods: remaining_methods, partial: partial_success });
            }
            Interactive::InfoRequest { name, instructions, prompts } => {
                let answers = match &prompts[..] {
                    [] => vec![],
                    // Most servers ask for the ordinary password this way.
                    [p] if !p.echo && p.prompt.to_lowercase().contains("password") && used.is_none() => {
                        let pw = password(me, saved, note).await?;
                        used = Some(pw.clone());
                        vec![pw]
                    }
                    ps => {
                        let prompts = ps.iter().map(|p| (p.prompt.trim().to_owned(), p.echo)).collect();
                        me.ask(AskKind::Questions { title: name, text: instructions, prompts }).await?
                    }
                };
                r = h.authenticate_keyboard_interactive_respond(answers.iter().map(|a| a.to_string()).collect()).await?;
            }
        }
    }
}

async fn load_key(me: &Inner) -> Result<russh::keys::PrivateKey, Fail> {
    let path = me.host.key_path.clone();
    let mut pass = me.secret.lock().clone();
    let mut note = None;
    for _ in 0..4 {
        let (p, w) = (path.clone(), pass.clone());
        let r = tokio::task::spawn_blocking(move || russh::keys::load_secret_key(p, w.as_ref().map(|w| w.as_str()))).await;
        match r.map_err(|e| Fail::Stop(e.to_string()))? {
            Ok(k) => {
                *me.secret.lock() = pass;
                return Ok(k);
            }
            Err(russh::keys::Error::IO(e)) => {
                return Err(Fail::Stop(format!("Can't open the key file {path}: {e}")));
            }
            Err(e) => {
                let encrypted = matches!(e, russh::keys::Error::KeyIsEncrypted);
                if !encrypted && pass.is_none() {
                    return Err(Fail::Stop(if path.ends_with(".pub") {
                        "That is the public half of the key. Choose the file without .pub.".into()
                    } else {
                        format!("{path} is not a key file this app can read ({e}).")
                    }));
                }
                if pass.is_some() {
                    note = Some("That passphrase is not right.".to_owned());
                }
                pass = me.ask(AskKind::Passphrase { path: path.clone(), note: note.clone() }).await?.pop();
            }
        }
    }
    *me.secret.lock() = None;
    Err(Fail::Stop("The key file's passphrase was wrong.".into()))
}

enum End {
    Quit,
    /// The shell ended by itself.
    Exited,
    Dropped(String),
}

async fn run(me: Arc<Inner>, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let (mut tries, mut been_up) = (0u32, false);
    loop {
        me.set(State::Connecting);
        let up = tokio::select! {
            r = connect(&me) => r,
            _ = until_quit(&mut rx) => return,
        };
        let (why, again) = match up {
            Ok(live) => {
                if been_up {
                    me.term.lock().note("Connected again");
                }
                (tries, been_up) = (0, true);
                me.live.send_replace(Some(live.clone()));
                let end = serve(&me, &live, &mut rx).await;
                me.live.send_replace(None);
                let _ = live.handle.disconnect(Disconnect::ByApplication, "", "").await;
                match end {
                    End::Quit => return,
                    End::Exited => ("Session ended.".to_owned(), false),
                    End::Dropped(why) => (why, me.host.reconnect),
                }
            }
            Err(Fail::Stop(why)) => (why, false),
            // A host that never answered is more likely mistyped than briefly away.
            Err(Fail::Retry(why)) => (why, been_up && me.host.reconnect),
        };
        if again {
            let wait = Duration::from_secs((1u64 << tries.min(5)).min(30));
            tries += 1;
            me.set(State::Lost { why, retry: Instant::now() + wait });
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                go = until_retry(&mut rx) => if !go { return },
            }
        } else {
            me.set(State::Closed { why });
            me.shared.bus.send(Msg::Closed(me.pane));
            if !until_retry(&mut rx).await {
                return;
            }
        }
    }
}

/// Throws away typing while there is no connection, so it can't arrive somewhere unexpected later.
async fn until_quit(rx: &mut mpsc::UnboundedReceiver<Cmd>) {
    while !matches!(rx.recv().await, None | Some(Cmd::Quit)) {}
}
async fn until_retry(rx: &mut mpsc::UnboundedReceiver<Cmd>) -> bool {
    loop {
        match rx.recv().await {
            None | Some(Cmd::Quit) => return false,
            Some(Cmd::Retry) => return true,
            _ => {}
        }
    }
}

async fn serve(me: &Arc<Inner>, live: &Arc<Live>, rx: &mut mpsc::UnboundedReceiver<Cmd>) -> End {
    if !me.files_only.load(Relaxed) {
        match shell(me, live, rx).await {
            Ok(None) => {} // Carry on for the file lists.
            Ok(Some(end)) => return end,
            Err(e) => return End::Dropped(explain(&e)),
        }
    }
    me.set(State::Ready);
    me.shared.bus.send(Msg::Ready(me.pane));
    loop {
        tokio::select! {
            c = rx.recv() => if matches!(c, None | Some(Cmd::Quit)) { return End::Quit },
            _ = tokio::time::sleep(Duration::from_secs(1)) => if !live.up() {
                return End::Dropped("The connection was lost.".into());
            },
        }
    }
}

enum Out {
    Bytes(Vec<u8>),
    Size(Size),
}

/// Runs the terminal. None means it is gone but the connection should stay for file lists.
async fn shell(me: &Arc<Inner>, live: &Arc<Live>, rx: &mut mpsc::UnboundedReceiver<Cmd>) -> Result<Option<End>, russh::Error> {
    let ch = live.handle.channel_open_session().await?;
    let mut size = me.term.lock().size();
    ch.request_pty(false, "xterm-256color", size.cols as u32, size.rows as u32, 0, 0, &[]).await?;
    match &me.tmux {
        Some(name) => {
            let cmd = format!(
                "exec sh -c 'if command -v tmux >/dev/null 2>&1; then exec tmux new-session -A -s {name}; fi; \
                 echo \"tmux is not installed on this server, so programs stop if the connection drops.\"; \
                 exec \"${{SHELL:-/bin/sh}}\" -l'"
            );
            ch.exec(true, cmd).await?;
        }
        None => ch.request_shell(true).await?,
    }
    let (mut read, write) = ch.split();

    // Sending waits when the server is busy, so it has its own task. Otherwise both sides
    // could end up waiting for the other to read first.
    let (out, mut outs) = mpsc::unbounded_channel::<Out>();
    let writer = tokio::spawn(async move {
        while let Some(o) = outs.recv().await {
            let sent = match o {
                Out::Bytes(b) => write.data_bytes(b).await,
                Out::Size(s) => write.window_change(s.cols as u32, s.rows as u32, 0, 0).await,
            };
            if sent.is_err() {
                return;
            }
        }
        let _ = write.close().await;
    });
    let writer = AbortOnDrop(writer);

    me.set(State::Ready);
    me.shared.bus.send(Msg::Ready(me.pane));
    let activity = Arc::new(Notify::new());
    let _follow = AbortOnDrop(tokio::spawn(follow(me.clone(), live.clone(), activity.clone())));

    let mut exited = false;
    loop {
        tokio::select! {
            c = rx.recv() => match c {
                None | Some(Cmd::Quit) => return Ok(Some(End::Quit)),
                Some(Cmd::Input(b)) => { let _ = out.send(Out::Bytes(b)); }
                Some(Cmd::Resize) => {
                    let now = me.term.lock().size();
                    if now != size {
                        size = now;
                        let _ = out.send(Out::Size(size));
                    }
                }
                Some(Cmd::Retry) => {}
                Some(Cmd::FilesOnly) => {
                    drop(out); // Lets the writer finish and close the terminal's channel.
                    std::mem::forget(writer);
                    return Ok(None);
                }
            },
            m = read.wait() => match m {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    let (fed, told) = {
                        let mut t = me.term.lock();
                        let before = t.announced.clone();
                        let fed = t.feed(&data);
                        (fed, (t.announced != before).then(|| t.announced.clone()).flatten())
                    };
                    if !fed.reply.is_empty() {
                        let _ = out.send(Out::Bytes(fed.reply));
                    }
                    if let Some(text) = fed.copy {
                        me.shared.bus.send(Msg::Copy(me.pane, text));
                    }
                    if let Some(dir) = told {
                        me.set_cwd(dir);
                    }
                    activity.notify_one();
                    me.shared.bus.wake();
                }
                Some(ChannelMsg::Failure) => {
                    me.term.lock().note("This account has no terminal. Its files are in the panel on the right.");
                    return Ok(None);
                }
                Some(ChannelMsg::ExitStatus { .. }) => exited = true,
                Some(ChannelMsg::Close) | None => {
                    return Ok(Some(if exited { End::Exited } else { End::Dropped("The connection was lost.".into()) }));
                }
                Some(_) => {}
            },
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Keeps `cwd` current by looking at the shell's folder after there has been output.
async fn follow(me: Arc<Inner>, live: Arc<Live>, activity: Arc<Notify>) {
    let probe = live.probe().await.clone();
    *me.system.lock() = probe.system.clone();
    me.shared.bus.wake();
    let Ok(sftp) = live.sftp().await else { return };
    loop {
        if me.term.lock().announced.is_some() {
            return; // The shell reports its folder itself.
        }
        let dir = match (&me.tmux, probe.shell_pid) {
            (Some(name), _) if probe.posix => {
                let q = format!("tmux display-message -p -t {name} '#{{pane_current_path}}'");
                live.exec(&q).await.ok().filter(|r| r.0 == 0).map(|r| r.1.trim_end().to_owned())
            }
            (_, Some(pid)) => sftp.read_link(format!("/proc/{pid}/cwd")).await.ok().map(|p| p.to_string_lossy().into_owned()),
            _ => return,
        };
        if let Some(d) = dir.filter(|d| d.starts_with('/')) {
            me.set_cwd(d.strip_suffix(" (deleted)").map(|d| rpath::parent(d).to_owned()).unwrap_or(d));
        }
        activity.notified().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_secret_only_answers_its_own_question() {
        let password = AskKind::Password { note: None };
        let phrase = AskKind::Passphrase { path: "k".into(), note: None };
        assert!(password.takes_saved(Auth::Password) && phrase.takes_saved(Auth::Key));
        assert!(!password.takes_saved(Auth::Key), "a server asking for a password must not get the key's passphrase");
        assert!(!password.takes_saved(Auth::Ask) && !phrase.takes_saved(Auth::Password));
        assert!(!AskKind::Password { note: Some("wrong".into()) }.takes_saved(Auth::Password));
        assert!(!AskKind::Questions { title: "".into(), text: "".into(), prompts: vec![] }.takes_saved(Auth::Password));
    }

    #[test]
    fn probe_output() {
        let p = read_probe("os Debian GNU/Linux 13\npid 812\n");
        assert_eq!(p, Probe { posix: true, system: "Debian GNU/Linux 13".into(), shell_pid: Some(812) });
        assert_eq!(read_probe("'exec' is not recognized"), Probe::default());
    }
}
