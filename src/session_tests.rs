//! The connection, files, copies and editing, against a real SSH server in this process.

use crate::bus::{Bus, Msg, Shared};
use crate::edit::{Edit, EditState};
use crate::files::{Fs, from_windows};
use crate::ssh::{Ask, AskKind, Link, State};
use crate::store::{Auth, Host, temp_data};
use crate::term::{Size, Terminal};
use crate::testserver::TestServer;
use crate::transfer::{Clash, JobState, Queue, Request};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

struct Rig {
    shared: Arc<Shared>,
    rx: Mutex<mpsc::Receiver<Msg>>,
    asked: Mutex<Vec<AskKind>>,
    dir: PathBuf,
}
impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

type Term = Arc<Mutex<Terminal>>;

fn rig() -> Rig {
    let data = temp_data();
    let (bus, rx) = Bus::new(|| {});
    let dir = data.0.clone();
    let shared = Shared { rt: tokio::runtime::Handle::current(), bus, data, known: Default::default(), salt: 7 };
    Rig { shared: Arc::new(shared), rx: Mutex::new(rx), asked: Mutex::default(), dir }
}

impl Rig {
    fn open(&self, host: Host) -> (Arc<Link>, Term) {
        let term = Arc::new(Mutex::new(Terminal::new(Size { cols: 80, rows: 24 })));
        (Link::open(self.shared.clone(), 1, host, 1, term.clone()), term)
    }
    /// Waits for something, answering questions with `answer` meanwhile. None cancels.
    async fn until(&self, what: &str, answer: impl Fn(&AskKind) -> Option<Vec<&'static str>>, mut done: impl FnMut() -> bool) {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < Duration::from_secs(25), "timed out: {what}");
            while let Ok(m) = self.rx.lock().try_recv() {
                if let Msg::Ask(Ask { kind, reply, .. }) = m {
                    if let Some(a) = answer(&kind) {
                        let _ = reply.send(a.into_iter().map(|s| s.to_owned().into()).collect());
                    }
                    self.asked.lock().push(kind);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    async fn wait(&self, what: &str, done: impl FnMut() -> bool) {
        self.until(what, usual, done).await
    }
    async fn ready(&self, l: &Link) {
        self.wait("connecting", || {
            if let State::Closed { why } = l.state() {
                panic!("closed: {why}");
            }
            l.state() == State::Ready
        })
        .await
    }
    async fn copy(&self, q: &mut Queue, r: Request) -> JobState {
        let j = q.add(r);
        self.wait("copy", || j.over()).await;
        j.state()
    }
}

fn usual(k: &AskKind) -> Option<Vec<&'static str>> {
    match k {
        AskKind::NewKey { .. } => Some(vec![]),
        AskKind::Password { .. } => Some(vec!["secret"]),
        AskKind::Questions { .. } => Some(vec!["123456"]),
        AskKind::Passphrase { .. } => Some(vec!["open sesame"]),
        AskKind::ChangedKey { .. } => None,
    }
}
fn shows(t: &Term, s: &str) -> bool {
    let mut t = t.lock();
    t.search(s);
    let n = t.search_count().1;
    t.search("");
    n > 0
}
fn closed(l: &Link) -> Option<String> {
    if let State::Closed { why } = l.state() { Some(why) } else { None }
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_follows_folder_resizes_and_exits() {
    let (r, s) = (rig(), TestServer::start("web-01").await);
    std::fs::create_dir_all(s.root.join("var/www")).unwrap();
    let (l, t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    r.wait("prompt", || shows(&t, "deploy@web-01")).await;
    r.wait("first folder", || l.cwd().as_deref() == Some("/home/deploy")).await;
    assert_eq!(l.system(), "Debian GNU/Linux 13 (trixie)");
    l.send(b"cd /var/www\r".to_vec());
    r.wait("followed folder", || l.cwd().as_deref() == Some("/var/www")).await;
    l.send(b"echo hello there\r".to_vec());
    r.wait("output", || shows(&t, "hello there")).await;
    t.lock().resize(Size { cols: 120, rows: 40 });
    l.resized();
    r.wait("resize", || *s.size.lock() == (120, 40)).await;
    l.send(b"exit\r".to_vec());
    r.wait("exit", || closed(&l).is_some()).await;
    assert_eq!(closed(&l).unwrap(), "Session ended.");
    l.retry();
    r.wait("new session", || l.state() == State::Ready).await;
    assert_eq!(s.logins.load(SeqCst), 2);
    let asked = r.asked.lock();
    assert!(matches!(asked[..], [AskKind::NewKey { .. }, AskKind::Password { .. }]), "asked once only: {asked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_passwords_stop_after_three_and_are_not_retried() {
    let (r, s) = (rig(), TestServer::start("a").await);
    let (l, _t) = r.open(s.host("deploy"));
    let bad = |k: &AskKind| Some(if matches!(k, AskKind::Password { .. }) { vec!["nope"] } else { vec![] });
    r.until("rejection", bad, || closed(&l).is_some()).await;
    assert_eq!(closed(&l).unwrap(), "The server didn't accept the login.");
    assert_eq!(r.asked.lock().len(), 4);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(closed(&l).is_some() && s.logins.load(SeqCst) == 0);

    let (l, _t) = r.open(s.host("deploy"));
    r.until("cancel", |_| None, || closed(&l).is_some()).await;
    assert_eq!(closed(&l).unwrap(), "Login cancelled.");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_time_codes() {
    let (r, s) = (rig(), TestServer::start("a").await);
    let (l, _t) = r.open(s.host("twofa"));
    r.ready(&l).await;
    let asked = r.asked.lock();
    assert!(matches!(&asked[1..], [AskKind::Password { .. }, AskKind::Questions { prompts, .. }] if prompts[0].0 == "Verification code:"), "{asked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn key_files() {
    let (r, s) = (rig(), TestServer::start("a").await);
    let make = |name: &str, kind: &str, pass: &str| {
        let p = r.dir.join(name);
        let o = std::process::Command::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe")
            .args(["-q", "-t", kind, "-N", pass, "-f"])
            .arg(&p)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        p.to_string_lossy().into_owned()
    };
    let host = |key: String| Host { auth: Auth::Key, key_path: key, ..s.host("keyed") };
    let (plain, locked, rsa) = (make("plain", "ed25519", ""), make("locked", "ed25519", "open sesame"), make("rsa", "rsa", ""));

    let (l, _t) = r.open(host(plain.clone()));
    r.ready(&l).await;
    let (l, _t) = r.open(host(rsa));
    r.ready(&l).await;
    let (l, _t) = r.open(host(locked.clone()));
    r.ready(&l).await;
    assert!(matches!(r.asked.lock().last(), Some(AskKind::Passphrase { note: None, .. })));

    let (l, _t) = r.open(host(plain.clone() + ".pub"));
    r.wait("public half", || closed(&l).is_some()).await;
    assert!(closed(&l).unwrap().contains("public half"), "{:?}", closed(&l));
    let (l, _t) = r.open(host("C:/nope".into()));
    r.wait("missing key", || closed(&l).is_some()).await;
    assert!(closed(&l).unwrap().contains("Can't open"));
    let (l, _t) = r.open(host(locked));
    r.until("wrong passphrase", |_| Some(vec!["bad"]), || closed(&l).is_some()).await;
    assert!(closed(&l).unwrap().contains("passphrase was wrong"));
    // A password login to a server that only takes keys says what to do.
    let (l, _t) = r.open(s.host("keyed"));
    r.wait("no passwords", || closed(&l).is_some()).await;
    assert!(closed(&l).unwrap().contains("choose a key file"));
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_identity_is_refused_unless_trusted() {
    let (r, s) = (rig(), TestServer::start("a").await);
    let (l, _t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    drop(l);
    s.identity.store(7, SeqCst);
    let (l, _t) = r.open(s.host("deploy"));
    r.wait("refusal", || closed(&l).is_some()).await;
    assert_eq!(closed(&l).unwrap(), "The server's identity was not trusted.");
    assert_eq!(s.logins.load(SeqCst), 1, "no password was sent");
    let trust = |k: &AskKind| if matches!(k, AskKind::ChangedKey { .. }) { Some(vec![]) } else { usual(k) };
    let (l, _t) = r.open(s.host("deploy"));
    r.until("trusting", trust, || l.state() == State::Ready).await;
    let n = r.asked.lock().len();
    let (l, _t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    assert!(matches!(r.asked.lock()[n..], [AskKind::Password { .. }]), "remembered");
    assert!(std::fs::read_to_string(r.dir.join("known_hosts.json")).unwrap().contains("SHA256:"));
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_by_itself() {
    let (r, s) = (rig(), TestServer::start("a").await);
    let (l, t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    s.drop_all();
    r.wait("notice", || matches!(l.state(), State::Lost { .. })).await;
    l.send(b"echo typed while away\r".to_vec());
    r.wait("back", || l.state() == State::Ready && s.logins.load(SeqCst) == 2).await;
    r.wait("note", || shows(&t, "Connected again")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(s.commands.lock().iter().all(|c| !c.contains("typed while away")));
    assert_eq!(r.asked.lock().len(), 2, "no new questions");

    s.away.store(true, SeqCst);
    s.drop_all();
    r.wait("gone", || matches!(l.state(), State::Lost { .. })).await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    s.away.store(false, SeqCst);
    l.retry();
    r.wait("back again", || l.state() == State::Ready).await;

    let (l, _t) = r.open(Host { reconnect: false, ..s.host("deploy") });
    r.ready(&l).await;
    s.drop_all();
    r.wait("stays closed", || closed(&l).is_some()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_address_is_explained() {
    let r = rig();
    let (l, _t) = r.open(Host { address: "127.0.0.1".into(), port: 9, user: "x".into(), ..Host::default() });
    r.wait("refused", || closed(&l).is_some()).await;
    assert!(closed(&l).unwrap().contains("refused the connection"), "{:?}", closed(&l));
}

#[tokio::test(flavor = "multi_thread")]
async fn tmux_and_closing_only_the_terminal() {
    let (r, s) = (rig(), TestServer::start("My box").await);
    let (l, _t) = r.open(Host { tmux: true, ..s.host("deploy") });
    r.wait("tmux", || s.commands.lock().iter().any(|c| c.contains("tmux new-session -A -s portside-My-box-1;"))).await;
    drop(l);
    let (l, _t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    l.close_terminal();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(l.state(), State::Ready);
    assert!(Fs::Server(l.clone()).list("/home").await.unwrap().iter().any(|e| e.name == "deploy"));
}

#[tokio::test(flavor = "multi_thread")]
async fn file_operations() {
    let (r, s) = (rig(), TestServer::start("a").await);
    s.put("/srv/app/it's here.txt", b"abc");
    s.put("/srv/keep.txt", b"keep");
    s.links.lock().insert("/srv/link".into(), "/srv/app".into());
    let (l, _t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    let f = Fs::Server(l.clone());
    assert_eq!(f.home().await.unwrap(), "/home/deploy");
    let v = f.list("/srv").await.unwrap();
    let get = |n: &str| v.iter().find(|e| e.name == n).unwrap().clone();
    assert_eq!((v.len(), get("app").dir, get("keep.txt").size, get("keep.txt").mode), (3, true, 4, 0o644));
    assert!(get("link").link && get("link").dir);

    assert_eq!(f.list("/nope").await.unwrap_err(), "No such file or folder.");
    f.make_dir("/srv/new").await.unwrap();
    f.make_file("/srv/new/x").await.unwrap();
    assert!(f.make_file("/srv/new/x").await.is_err());
    assert_eq!(f.rename("/srv/new", "/srv/app").await.unwrap_err(), "app already exists here.");
    f.rename("/srv/new", "/srv/new2").await.unwrap();
    assert!(s.get("/srv/new2/x").is_some());
    // Deleting a link leaves what it points to.
    f.delete("/srv/link").await.unwrap();
    assert!(s.get("/srv/app/it's here.txt").is_some());
    f.delete("/srv/app/it's here.txt").await.unwrap();
    f.delete("/srv/new2").await.unwrap();
    assert!(s.commands.lock().iter().any(|c| c == "rm -rf -- '/srv/new2'"));
    let left: Vec<String> = f.list("/srv").await.unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(f.delete("/").await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_in_every_direction() {
    let (r, a, b) = (rig(), TestServer::start("a").await, TestServer::start("b").await);
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    a.put("/data/set/big.bin", &big);
    a.put("/data/set/deep/er/small.txt", b"small");
    a.put("/data/set/empty", b"");
    a.put("/data/what?.txt".replace('?', "").as_str(), b"w");
    a.modes.lock().insert("/data/set/big.bin".into(), 0o750);
    let ((la, _ta), (lb, _tb)) = (r.open(a.host("deploy")), r.open(b.host("deploy")));
    r.ready(&la).await;
    r.ready(&lb).await;
    let (fa, fb) = (Fs::Server(la.clone()), Fs::Server(lb.clone()));
    let mut q = Queue::new(r.shared.clone());
    let req = |from: &Fs, p: &str, to: &Fs, dir: &str, clash| Request { from: from.clone(), paths: vec![p.into()], to: to.clone(), dir: dir.into(), clash };

    // Server to server.
    assert_eq!(r.copy(&mut q, req(&fa, "/data/set", &fb, "/home/deploy", Clash::Replace)).await, JobState::Done);
    assert!(b.get("/home/deploy/set/big.bin").unwrap() == big);
    assert_eq!(b.get("/home/deploy/set/deep/er/small.txt").unwrap(), b"small");
    assert_eq!(b.get("/home/deploy/set/empty").unwrap(), b"");
    assert_eq!(b.modes.lock()["/home/deploy/set/big.bin"], 0o750);
    let p = q.jobs[0].progress.lock().clone();
    assert_eq!((p.done, p.total, p.files, p.files_total), (3_000_005, 3_000_005, 3, 3));

    // Clashes.
    let again = req(&fa, "/data/set", &fb, "/home/deploy", Clash::Skip);
    assert_eq!(again.clashes().await.unwrap(), ["set"]);
    b.put("/home/deploy/set/deep/er/small.txt", b"changed");
    r.copy(&mut q, again).await;
    assert_eq!(b.get("/home/deploy/set/deep/er/small.txt").unwrap(), b"changed");
    r.copy(&mut q, req(&fa, "/data/set", &fb, "/home/deploy", Clash::KeepBoth)).await;
    assert_eq!(b.get("/home/deploy/set (2)/deep/er/small.txt").unwrap(), b"small");
    r.copy(&mut q, req(&fa, "/data/set", &fb, "/home/deploy", Clash::Replace)).await;
    assert_eq!(b.get("/home/deploy/set/deep/er/small.txt").unwrap(), b"small");

    // To this PC and back.
    let pc = from_windows(&r.dir.to_string_lossy());
    assert_eq!(r.copy(&mut q, req(&fb, "/home/deploy/set", &Fs::Pc, &pc, Clash::Replace)).await, JobState::Done);
    assert!(std::fs::read(r.dir.join("set/big.bin")).unwrap() == big);
    assert_eq!(r.copy(&mut q, req(&Fs::Pc, &format!("{pc}/set"), &fa, "/home", Clash::Replace)).await, JobState::Done);
    assert!(a.get("/home/set/big.bin").unwrap() == big);

    // Within one server it runs cp there. Copying in place makes a second one.
    let n = a.commands.lock().len();
    assert_eq!(r.copy(&mut q, req(&fa, "/data/set", &fa, "/home/deploy", Clash::Replace)).await, JobState::Done);
    assert!(a.commands.lock()[n..].iter().any(|c| c.contains("cp -a -- '/data/set'/. ")));
    assert!(a.get("/home/deploy/set/big.bin").unwrap() == big);
    assert_eq!(r.copy(&mut q, req(&fa, "/data/set/empty", &fa, "/data/set", Clash::Replace)).await, JobState::Done);
    assert!(a.get("/data/set/empty (2)").is_some());

    // Refused before starting.
    assert!(req(&fa, "/data", &fa, "/data/set/deep", Clash::Replace).check().is_err());
    assert!(req(&fa, "/data/set", &fa, "/data/set", Clash::Replace).check().is_err());
    assert!(req(&fa, "/data/set", &fb, "/data/set", Clash::Replace).check().is_ok());
    assert!(matches!(r.copy(&mut q, req(&fa, "/data/none", &fb, "/home", Clash::Replace)).await, JobState::Failed(_)));

    // Nothing half-finished is left anywhere.
    for d in [&a.root, &b.root, &r.dir] {
        let o = std::process::Command::new("cmd").args(["/c", "dir", "/s", "/b", "/a"]).arg(d).output().unwrap();
        assert!(!String::from_utf8_lossy(&o.stdout).contains("portside-part"));
    }
    q.clear();
    assert!(q.jobs.is_empty() && !q.busy());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_resumes_after_a_drop_and_can_be_cancelled() {
    let (r, a) = (rig(), TestServer::start("a").await);
    let big: Vec<u8> = (0..12_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 11) as u8).collect();
    std::fs::write(r.dir.join("big.bin"), &big).unwrap();
    let (l, _t) = r.open(a.host("deploy"));
    r.ready(&l).await;
    let mut q = Queue::new(r.shared.clone());
    let pc = from_windows(&r.dir.to_string_lossy());
    let up = Request { from: Fs::Pc, paths: vec![format!("{pc}/big.bin")], to: Fs::Server(l.clone()), dir: "/home".into(), clash: Clash::Replace };
    a.slow.store(3, SeqCst);
    let j = q.add(up.clone());
    r.wait("half way", || j.progress.lock().done > 7_000_000).await;
    a.drop_all();
    r.wait("pause", || matches!(j.state(), JobState::Paused(_))).await;
    a.slow.store(0, SeqCst);
    r.wait("finish", || j.over()).await;
    assert_eq!(j.state(), JobState::Done);
    assert!(a.get("/home/big.bin").unwrap() == big, "the resumed file is whole");

    a.slow.store(20, SeqCst);
    let j = q.add(Request { dir: "/home/deploy".into(), ..up });
    r.wait("started", || j.progress.lock().done > 500_000).await;
    j.cancel();
    a.slow.store(0, SeqCst);
    r.wait("cancel", || j.over()).await;
    assert_eq!(j.state(), JobState::Cancelled);
    assert_eq!(std::fs::read_dir(a.root.join("home/deploy")).unwrap().count(), 0, "the part was removed");
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_uploads_each_save() {
    let (r, s) = (rig(), TestServer::start("a").await);
    s.put("/etc/app.conf", b"one");
    s.modes.lock().insert("/etc/app.conf".into(), 0o600);
    let (l, _t) = r.open(s.host("deploy"));
    r.ready(&l).await;
    let e = Edit::open(r.shared.clone(), Fs::Server(l.clone()), "/etc/app.conf".into(), String::new());
    r.wait("opening", || matches!(e.state(), EditState::Open(None))).await;
    assert_eq!(std::fs::read(&e.local).unwrap(), b"one");
    std::fs::write(&e.local, b"two").unwrap();
    r.wait("upload", || s.get("/etc/app.conf").unwrap() == b"two" && matches!(e.state(), EditState::Open(Some(_)))).await;
    assert_eq!(s.modes.lock()["/etc/app.conf"], 0o600);

    // Changed on the server meanwhile: ask, and only overwrite when told to.
    s.put("/etc/app.conf", b"someone else");
    std::fs::write(&e.local, b"three").unwrap();
    r.wait("clash", || e.state() == EditState::Clash).await;
    assert_eq!(s.get("/etc/app.conf").unwrap(), b"someone else");
    e.choose(true);
    r.wait("overwrite", || s.get("/etc/app.conf").unwrap() == b"three").await;
    r.wait("settled", || matches!(e.state(), EditState::Open(_))).await;

    // A save while disconnected arrives after reconnecting.
    s.away.store(true, SeqCst);
    s.drop_all();
    std::fs::write(&e.local, b"four").unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    s.away.store(false, SeqCst);
    l.retry();
    r.wait("late upload", || s.get("/etc/app.conf").unwrap() == b"four").await;
    r.wait("settled", || matches!(e.state(), EditState::Open(_))).await;
    e.end();
    assert!(!e.local.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_stay_private_and_out_of_links() {
    use tokio::io::AsyncWriteExt;
    let (r, a, b) = (rig(), TestServer::start("a").await, TestServer::start("b").await);
    a.put("srv/secret.key", b"private");
    a.put("srv/tool", b"program");
    a.put("srv/it's\u{202e}odd", b"odd");
    a.modes.lock().extend([("/srv/secret.key".to_owned(), 0o600), ("/srv/tool".to_owned(), 0o4755)]);
    std::fs::create_dir_all(b.root.join("tmp")).unwrap();
    let ((la, _t), (lb, _u)) = (r.open(a.host("deploy")), r.open(b.host("deploy")));
    r.ready(&la).await;
    r.ready(&lb).await;
    let (from, to) = (Fs::Server(la), Fs::Server(lb));
    let mut q = Queue::new(r.shared.clone());
    let paths = vec!["/srv/secret.key".to_owned(), "/srv/tool".to_owned()];
    let end = r.copy(&mut q, Request { from: from.clone(), paths, to: to.clone(), dir: "/tmp".into(), clash: Clash::Replace }).await;
    assert_eq!(end, JobState::Done);
    let opened = b.opened.lock().clone();
    let part = opened.iter().find(|o| o.0.contains("secret.key")).unwrap();
    assert_eq!(part.1.map(|m| m & 0o777), Some(0o600), "never readable by others, not even while copying");
    assert_eq!(b.modes.lock().get("/tmp/tool"), Some(&0o755), "set-user-ID is not carried over");

    // Someone else on the server put a link where the unfinished copy goes.
    b.put("home/deploy/.bashrc", b"mine");
    b.links.lock().insert("/tmp/x.portside-part".into(), "/home/deploy/.bashrc".into());
    assert_eq!(to.part_size("/tmp/x.portside-part").await.unwrap(), 0);
    let mut w = to.write_part("/tmp/x.portside-part", 0, Some(0o600)).await.unwrap();
    w.write_all(b"new").await.unwrap();
    w.shutdown().await.unwrap();
    assert_eq!(b.get("/home/deploy/.bashrc").unwrap(), b"mine");
    assert_eq!(b.get("/tmp/x.portside-part").unwrap(), b"new");
}
