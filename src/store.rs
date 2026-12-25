//! Saved hosts, folders and settings, and the files they live in beside the exe.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub type Id = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Auth {
    #[default]
    Password,
    Key,
    Ask,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Host {
    pub id: Id,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
    pub key_path: String,
    pub color: usize,
    pub tag: String,
    pub folder: Option<Id>,
    /// Seconds between keepalives; 0 is off.
    pub keepalive: u32,
    pub reconnect: bool,
    pub tmux: bool,
    /// A password or passphrase for this host is in the vault.
    pub has_secret: bool,
}

impl Default for Host {
    fn default() -> Self {
        Host {
            id: 0,
            name: String::new(),
            address: String::new(),
            port: 22,
            user: String::new(),
            auth: Auth::Password,
            key_path: String::new(),
            color: 1,
            tag: String::new(),
            folder: None,
            keepalive: 30,
            reconnect: true,
            tmux: false,
            has_secret: false,
        }
    }
}

impl Host {
    pub fn login(&self) -> String {
        if self.port == 22 {
            format!("{}@{}", self.user, self.address)
        } else {
            format!("{}@{}:{}", self.user, self.address, self.port)
        }
    }
    pub fn secret_key(&self) -> String {
        format!("host:{}", self.id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiKind {
    #[default]
    Claude,
    OpenAi,
    Local,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    pub on: bool,
    pub kind: AiKind,
    pub url: String,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub left: f32,
    pub right: f32,
    pub left_on: bool,
    pub right_on: bool,
    pub font: f32,
    /// The size of the window, without its frame.
    pub window: [f32; 2],
    pub maximized: bool,
    pub hidden_files: bool,
    /// Empty means whatever Windows opens the file with.
    pub editor: String,
    pub download_to: String,
    /// See `Shared::salt`. Zero until the first start.
    pub copy_salt: u64,
    pub ai: AiConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            left: 230.0,
            right: 330.0,
            left_on: true,
            right_on: true,
            font: 14.0,
            window: [1320.0, 820.0],
            maximized: false,
            hidden_files: true,
            editor: String::new(),
            download_to: String::new(),
            copy_salt: 0,
            ai: AiConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Book {
    pub next: Id,
    pub folders: Vec<Folder>,
    /// Order here is the order on screen within each folder.
    pub hosts: Vec<Host>,
    pub settings: Settings,
}

/// Hosts and folders as they were, for Undo.
#[derive(Clone)]
pub struct Snapshot(Vec<Folder>, Vec<Host>);

impl Book {
    pub fn new_id(&mut self) -> Id {
        self.next += 1;
        self.next
    }
    pub fn host(&self, id: Id) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }
    pub fn host_mut(&mut self, id: Id) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|h| h.id == id)
    }
    pub fn folder(&self, id: Id) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }
    pub fn folder_mut(&mut self, id: Id) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.id == id)
    }
    pub fn in_folder(&self, folder: Option<Id>) -> Vec<&Host> {
        self.hosts.iter().filter(|h| h.folder == folder).collect()
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot(self.folders.clone(), self.hosts.clone())
    }
    pub fn restore(&mut self, s: Snapshot) {
        self.folders = s.0;
        self.hosts = s.1;
    }

    /// Adds or replaces a host. Names must be unique so tabs are never ambiguous.
    pub fn put_host(&mut self, mut h: Host) -> Result<Id, String> {
        h.name = h.name.trim().to_owned();
        if h.name.is_empty() {
            h.name = h.address.clone();
        }
        if self.hosts.iter().any(|o| o.id != h.id && o.name.eq_ignore_ascii_case(&h.name)) {
            return Err(format!("You already have a host called {}. Pick another name.", h.name));
        }
        if h.folder.is_some_and(|f| self.folder(f).is_none()) {
            h.folder = None;
        }
        if h.id == 0 {
            h.id = self.new_id();
        }
        let id = h.id;
        match self.host_mut(id) {
            Some(old) => *old = h,
            None => self.hosts.push(h),
        }
        Ok(id)
    }

    pub fn rename_host(&mut self, id: Id, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a name.".into());
        }
        let Some(mut h) = self.host(id).cloned() else { return Ok(()) };
        h.name = name.to_owned();
        self.put_host(h).map(|_| ())
    }

    pub fn add_folder(&mut self, name: &str) -> Result<Id, String> {
        self.check_folder_name(name, 0)?;
        let id = self.new_id();
        self.folders.push(Folder { id, name: name.trim().to_owned(), closed: false });
        Ok(id)
    }

    /// Finds the folder with this name, or makes it. An empty name means no folder.
    pub fn folder_named(&mut self, name: &str) -> Result<Option<Id>, String> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        match self.folders.iter().find(|f| f.name.eq_ignore_ascii_case(name)) {
            Some(f) => Ok(Some(f.id)),
            None => self.add_folder(name).map(Some),
        }
    }

    pub fn free_folder_name(&self) -> String {
        let taken = |n: &str| self.folders.iter().any(|f| f.name == n);
        if !taken("New folder") {
            return "New folder".into();
        }
        (2..).map(|i| format!("New folder {i}")).find(|n| !taken(n)).unwrap()
    }

    fn check_folder_name(&self, name: &str, me: Id) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            Err("Enter a name.".into())
        } else if name.eq_ignore_ascii_case("This PC") {
            Err("This PC is used by the app. Pick another name.".into())
        } else if self.folders.iter().any(|f| f.id != me && f.name.eq_ignore_ascii_case(name)) {
            Err(format!("There is already a folder called {name}."))
        } else {
            Ok(())
        }
    }

    pub fn rename_folder(&mut self, id: Id, name: &str) -> Result<(), String> {
        self.check_folder_name(name, id)?;
        if let Some(f) = self.folder_mut(id) {
            f.name = name.trim().to_owned();
        }
        Ok(())
    }

    /// Moves hosts into a folder, before a given host or at the end.
    pub fn move_hosts(&mut self, ids: &[Id], folder: Option<Id>, before: Option<Id>) {
        let mut moved: Vec<Host> = vec![];
        self.hosts.retain(|h| {
            let take = ids.contains(&h.id);
            if take {
                moved.push(Host { folder, ..h.clone() });
            }
            !take
        });
        let at = before
            .and_then(|b| self.hosts.iter().position(|h| h.id == b))
            .or_else(|| self.hosts.iter().rposition(|h| h.folder == folder).map(|i| i + 1))
            .unwrap_or(self.hosts.len());
        self.hosts.splice(at..at, moved);
    }

    pub fn move_folder(&mut self, id: Id, target: Id, after: bool) {
        if id == target || self.folder(target).is_none() {
            return;
        }
        let Some(i) = self.folders.iter().position(|f| f.id == id) else { return };
        let f = self.folders.remove(i);
        let t = self.folders.iter().position(|f| f.id == target).unwrap();
        self.folders.insert(t + after as usize, f);
    }

    pub fn delete_hosts(&mut self, ids: &[Id]) {
        self.hosts.retain(|h| !ids.contains(&h.id));
    }

    pub fn delete_folder(&mut self, id: Id, keep_hosts: bool) {
        if keep_hosts {
            self.hosts.iter_mut().filter(|h| h.folder == Some(id)).for_each(|h| h.folder = None);
        } else {
            self.hosts.retain(|h| h.folder != Some(id));
        }
        self.folders.retain(|f| f.id != id);
    }
}

/// Splits `user@host:port`. The user and port are optional; IPv6 needs brackets for a port.
pub fn parse_address(s: &str) -> Option<(Option<String>, String, Option<u16>)> {
    let s = s.trim();
    let s = s.strip_prefix("ssh ").unwrap_or(s).trim();
    let s = s.strip_prefix("ssh://").unwrap_or(s);
    let (user, rest) = match s.rsplit_once('@') {
        Some((u, r)) => (Some(u.to_owned()), r),
        None => (None, s),
    };
    if user.as_deref().is_some_and(|u| u.is_empty() || u.contains(char::is_whitespace)) {
        return None;
    }
    let (host, port) = if let Some(r) = rest.strip_prefix('[') {
        let (h, tail) = r.split_once(']')?;
        let port = match tail {
            "" => None,
            t => Some(t.strip_prefix(':')?.parse().ok()?),
        };
        (h, port)
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':')?;
        (h, Some(p.parse().ok()?))
    } else {
        (rest, None)
    };
    let ok = !host.is_empty() && !host.starts_with('-') && host.chars().all(|c| c.is_alphanumeric() || ".-_:%".contains(c));
    (ok && port != Some(0)).then(|| (user, host.to_owned(), port))
}

/// What a tab held, so it can be opened again next time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Spot {
    Host(Id),
    /// Connected without being saved.
    Quick(Host),
    Local(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    pub tree: crate::layout::Node,
    pub spots: BTreeMap<u64, Spot>,
    pub focus: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindow {
    pub tabs: Vec<SavedTab>,
    pub current: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Known {
    Same,
    New,
    /// The fingerprint seen before.
    Changed(String),
}

/// Identity keys of servers seen before, by `address:port`, then key type.
#[derive(Default, Serialize, Deserialize)]
pub struct KnownHosts(BTreeMap<String, BTreeMap<String, String>>);

impl KnownHosts {
    pub fn check(&self, addr: &str, kind: &str, fingerprint: &str) -> Known {
        match self.0.get(&addr.to_lowercase()) {
            None => Known::New,
            Some(keys) => match keys.get(kind) {
                Some(f) if f == fingerprint => Known::Same,
                Some(f) => Known::Changed(f.clone()),
                // A server we know showing a key type we have not seen is still a surprise.
                None => Known::Changed(keys.values().next().cloned().unwrap_or_default()),
            },
        }
    }
    /// The type of key seen before at this address.
    pub fn kind(&self, addr: &str) -> Option<String> {
        self.0.get(&addr.to_lowercase())?.keys().next().cloned()
    }
    pub fn trust(&mut self, addr: &str, kind: &str, fingerprint: &str) {
        self.0.insert(addr.to_lowercase(), BTreeMap::from([(kind.to_owned(), fingerprint.to_owned())]));
    }
}

/// The `data` folder beside the exe.
#[derive(Clone, Debug)]
pub struct Data(pub PathBuf);

impl Data {
    /// Beside the exe, or `PORTSIDE_DATA` when set.
    pub fn locate() -> Result<Data> {
        let dir = match std::env::var_os("PORTSIDE_DATA") {
            Some(d) => PathBuf::from(d),
            None => std::env::current_exe()?.parent().context("no folder for the exe")?.join("data"),
        };
        std::fs::create_dir_all(&dir).with_context(|| format!("Can't create {}", dir.display()))?;
        Ok(Data(dir))
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Missing gives the default. A damaged file is set aside, never overwritten.
    pub fn load<T: DeserializeOwned + Default>(&self, name: &str) -> (T, Option<String>) {
        let p = self.path(name);
        let Ok(text) = std::fs::read(&p) else { return (T::default(), None) };
        match serde_json::from_slice(&text) {
            Ok(v) => (v, None),
            Err(e) => {
                let aside = self.path(&format!("{name}.damaged"));
                let _ = std::fs::rename(&p, &aside);
                (T::default(), Some(format!("{name} could not be read ({e}). It was kept as {}.", aside.display())))
            }
        }
    }
    pub fn save<T: Serialize>(&self, name: &str, v: &T) -> Result<()> {
        write_atomic(&self.path(name), &serde_json::to_vec_pretty(v)?)
    }
}

/// Never leaves a half-written file behind, even if the PC loses power.
pub fn write_atomic(p: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = p.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp).with_context(|| format!("Can't write {}", tmp.display()))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, p).with_context(|| format!("Can't write {}", p.display()))
}

#[cfg(test)]
pub fn temp_data() -> Data {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).unwrap();
    let d = std::env::temp_dir().join(format!("portside-test-{:x}", u64::from_le_bytes(b)));
    std::fs::create_dir_all(&d).unwrap();
    Data(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> (Book, Id, Id, Vec<Id>) {
        let mut b = Book::default();
        let (p, t) = (b.add_folder("Production").unwrap(), b.add_folder("Testing").unwrap());
        let ids = [("web-01", p), ("web-02", p), ("db", p), ("staging", t)]
            .map(|(n, f)| b.put_host(Host { name: n.into(), address: n.into(), folder: Some(f), ..Host::default() }).unwrap());
        (b, p, t, ids.to_vec())
    }
    fn names(b: &Book, f: Option<Id>) -> String {
        b.in_folder(f).iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn moving_hosts_keeps_order() {
        let (mut b, p, t, h) = book();
        b.move_hosts(&[h[0]], Some(t), None);
        assert_eq!((names(&b, Some(p)), names(&b, Some(t))), ("web-02 db".into(), "staging web-01".into()));
        b.move_hosts(&[h[3]], Some(p), Some(h[2]));
        assert_eq!(names(&b, Some(p)), "web-02 staging db");
        b.move_hosts(&[h[2], h[1]], Some(t), Some(h[0]));
        assert_eq!(names(&b, Some(t)), "web-02 db web-01");
        b.move_hosts(&[h[0]], None, None);
        assert_eq!(names(&b, None), "web-01");
    }

    #[test]
    fn folders_reorder_rename_and_delete() {
        let (mut b, p, t, _) = book();
        b.move_folder(p, t, true);
        assert_eq!(b.folders[0].id, t);
        b.move_folder(p, t, false);
        assert_eq!(b.folders[0].id, p);
        assert!(b.rename_folder(p, "testing").is_err());
        assert!(b.rename_folder(p, "this pc").is_err());
        b.rename_folder(p, "Live").unwrap();
        assert_eq!(names(&b, Some(p)), "web-01 web-02 db");

        let before = b.snapshot();
        b.delete_folder(p, true);
        assert_eq!(names(&b, None), "web-01 web-02 db");
        b.restore(before);
        b.delete_folder(p, false);
        assert_eq!(b.hosts.len(), 1);
    }

    #[test]
    fn names_stay_unique() {
        let (mut b, _, _, h) = book();
        assert!(b.rename_host(h[0], "WEB-02").is_err());
        assert!(b.put_host(Host { name: "db".into(), ..Host::default() }).is_err());
        b.rename_host(h[0], " front ").unwrap();
        assert_eq!(b.hosts[0].name, "front");
        assert_eq!(b.folder_named("production").unwrap(), b.folders.first().map(|f| f.id));
        assert_eq!(b.folder_named(" ").unwrap(), None);
    }

    #[test]
    fn addresses() {
        let p = |s| parse_address(s);
        assert_eq!(p("root@10.0.0.1:2222"), Some((Some("root".into()), "10.0.0.1".into(), Some(2222))));
        assert_eq!(p("ssh me@example.com"), Some((Some("me".into()), "example.com".into(), None)));
        assert_eq!(p("[fe80::1]:22"), Some((None, "fe80::1".into(), Some(22))));
        assert_eq!(p("fe80::1"), Some((None, "fe80::1".into(), None)));
        for bad in ["", "me@", "a b", "host:99999", "host:0", "-oProxyCommand=x", "@host"] {
            assert_eq!(p(bad), None, "{bad}");
        }
    }

    #[test]
    fn changed_keys_are_noticed() {
        let mut k = KnownHosts::default();
        assert_eq!(k.check("a:22", "ed25519", "F1"), Known::New);
        k.trust("a:22", "ed25519", "F1");
        assert_eq!(k.check("a:22", "ed25519", "F1"), Known::Same);
        assert_eq!(k.check("a:22", "ed25519", "F2"), Known::Changed("F1".into()));
        assert_eq!(k.check("a:22", "rsa", "F9"), Known::Changed("F1".into()));
        assert_eq!(k.check("a:2222", "ed25519", "F2"), Known::New);
    }

    #[test]
    fn saving_and_loading() {
        let d = temp_data();
        let (b, ..) = book();
        d.save("portside.json", &b).unwrap();
        assert_eq!(d.load::<Book>("portside.json").0, b);
        assert_eq!(d.load::<Book>("missing.json"), (Book::default(), None));
        std::fs::write(d.path("portside.json"), "{ broken").unwrap();
        let (v, warn) = d.load::<Book>("portside.json");
        assert!(v == Book::default() && warn.is_some());
        assert_eq!(std::fs::read_to_string(d.path("portside.json.damaged")).unwrap(), "{ broken");
        // Settings from an older version still load.
        std::fs::write(d.path("portside.json"), r#"{"hosts":[{"id":4,"name":"x"}]}"#).unwrap();
        assert_eq!(d.load::<Book>("portside.json").0.hosts[0].port, 22);
        let _ = std::fs::remove_dir_all(d.0);
    }
}
