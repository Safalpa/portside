//! Files on a server or on this PC, behind one set of operations.
//!
//! Paths always use `/`. On this PC, `C:\Users` is written `/C:/Users` and `/` lists the drives.

use crate::rpath;
use crate::ssh::{Link, Live};
use russh_sftp::client::{SftpSession, error::Error as SftpError};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

pub type Reader = Box<dyn AsyncRead + Send + Unpin>;
pub type Writer = Box<dyn AsyncWrite + Send + Unpin>;
type Res<T> = Result<T, String>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    /// A folder, or a link to one.
    pub dir: bool,
    pub link: bool,
    pub hidden: bool,
    pub size: u64,
    pub mtime: u64,
    /// Unix permissions; 0 when there are none.
    pub mode: u32,
}

#[derive(Clone)]
pub enum Fs {
    Pc,
    Server(Arc<Link>),
}

pub fn from_windows(p: &str) -> String {
    let p = p.strip_prefix(r"\\?\").unwrap_or(p).replace('\\', "/");
    match p.strip_prefix("//") {
        Some(share) => format!("/UNC/{share}"),
        None => format!("/{}", p.trim_start_matches('/').trim_end_matches('/')),
    }
}

pub fn to_windows(p: &str) -> PathBuf {
    if let Some(share) = p.strip_prefix("/UNC/") {
        return PathBuf::from(format!(r"\\{}", share.replace('/', r"\")));
    }
    let p = p.trim_start_matches('/').replace('/', r"\");
    PathBuf::from(if p.len() == 2 && p.ends_with(':') { p + r"\" } else { p })
}

/// True for a folder on one of this PC's drives, such as `/C:/Users`, and not on another computer.
pub fn on_a_drive(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' && matches!(b.get(3), None | Some(b'/'))
}

pub fn sftp_error(e: &SftpError) -> String {
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => "No such file or folder.".into(),
            StatusCode::PermissionDenied => "You don't have permission.".into(),
            StatusCode::OpUnsupported => "The server doesn't support this.".into(),
            StatusCode::Failure if s.error_message.is_empty() || s.error_message == "Failure" => "The server refused.".into(),
            _ => s.error_message.clone(),
        },
        SftpError::Timeout => "The server took too long to answer.".into(),
        SftpError::IO(_) => "The connection was lost.".into(),
        e => e.to_string(),
    }
}

fn io_error(e: std::io::Error) -> String {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => "No such file or folder.".into(),
        K::PermissionDenied => "You don't have permission, or another program is using it.".into(),
        K::StorageFull => "The disk is full.".into(),
        _ => e.to_string(),
    }
}

fn missing(e: &SftpError) -> bool {
    matches!(e, SftpError::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

fn seconds(t: std::io::Result<SystemTime>) -> u64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

fn remote_entry(name: String, a: &FileAttributes) -> Entry {
    let t = a.file_type();
    Entry {
        hidden: name.starts_with('.'),
        name,
        dir: t.is_dir(),
        link: t.is_symlink(),
        size: a.size.unwrap_or(0),
        mtime: a.mtime.unwrap_or(0) as u64,
        mode: a.permissions.unwrap_or(0) & 0o7777,
    }
}

fn local_entry(name: String, m: &std::fs::Metadata, link: bool) -> Entry {
    use std::os::windows::fs::MetadataExt;
    Entry {
        hidden: name.starts_with('.') || m.file_attributes() & 0x6 != 0, // Hidden or system.
        name,
        dir: m.is_dir(),
        link,
        size: if m.is_dir() { 0 } else { m.len() },
        mtime: seconds(m.modified()),
        mode: 0,
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> Res<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())?.map_err(io_error)
}

fn list_pc(p: &str) -> std::io::Result<Vec<Entry>> {
    if p == "/" {
        let drives = ('A'..='Z').filter(|c| std::fs::metadata(format!("{c}:\\")).is_ok());
        return Ok(drives.map(|c| Entry { name: format!("{c}:"), dir: true, ..Entry::default() }).collect());
    }
    let mut v = vec![];
    for e in std::fs::read_dir(to_windows(p))? {
        let Ok(e) = e else { continue };
        let Ok(own) = e.metadata() else { continue };
        let link = own.file_type().is_symlink();
        let m = if link { std::fs::metadata(e.path()).unwrap_or(own) } else { own };
        v.push(local_entry(e.file_name().to_string_lossy().into_owned(), &m, link));
    }
    Ok(v)
}

impl Fs {
    pub fn label(&self) -> &str {
        match self {
            Fs::Pc => "This PC",
            Fs::Server(l) => &l.host.name,
        }
    }
    /// Tells places apart: two terminals on the same account see the same files.
    pub fn place(&self) -> String {
        match self {
            Fs::Pc => "pc".into(),
            Fs::Server(l) => format!("{}@{}:{}", l.host.user, l.host.address, l.host.port),
        }
    }
    pub fn same(&self, o: &Fs) -> bool {
        self.place() == o.place()
    }
    pub fn is_pc(&self) -> bool {
        matches!(self, Fs::Pc)
    }
    pub fn link(&self) -> Option<&Arc<Link>> {
        match self {
            Fs::Pc => None,
            Fs::Server(l) => Some(l),
        }
    }
    /// False only for a server that isn't connected right now.
    pub fn up(&self) -> bool {
        self.link().is_none_or(|l| l.live().is_some())
    }

    fn live(link: &Link) -> Res<Arc<Live>> {
        link.live().ok_or_else(|| "Not connected.".into())
    }
    async fn sftp(link: &Link) -> Res<Arc<SftpSession>> {
        Self::live(link)?.sftp().await
    }

    pub async fn home(&self) -> Res<String> {
        match self {
            Fs::Pc => Ok(from_windows(&std::env::var("USERPROFILE").unwrap_or("C:\\".into()))),
            Fs::Server(l) => Self::live(l)?.home().await,
        }
    }

    pub async fn list(&self, dir: &str) -> Res<Vec<Entry>> {
        match self {
            Fs::Pc => {
                let d = dir.to_owned();
                blocking(move || list_pc(&d)).await
            }
            Fs::Server(l) => {
                let s = Self::sftp(l).await?;
                let mut v = vec![];
                for e in s.read_dir(dir).await.map_err(|e| sftp_error(&e))? {
                    let name = e.file_name().to_string_lossy().into_owned();
                    // A name with a slash could point a download outside the chosen folder.
                    if !name.contains('/') && !name.is_empty() {
                        v.push(remote_entry(name, &e.metadata()));
                    }
                }
                // Show links by what they lead to. Asked all at once, so it costs one round trip.
                let mut asks = tokio::task::JoinSet::new();
                for (i, e) in v.iter().enumerate().filter(|(_, e)| e.link) {
                    let (s, p) = (s.clone(), rpath::join(dir, &e.name));
                    asks.spawn(async move { (i, s.metadata(p).await) });
                }
                while let Some(r) = asks.join_next().await {
                    if let Ok((i, Ok(a))) = r {
                        let t = remote_entry(String::new(), &a);
                        (v[i].dir, v[i].size, v[i].mtime) = (t.dir, t.size, t.mtime);
                    }
                }
                Ok(v)
            }
        }
    }

    /// Follows links. None when it doesn't exist.
    pub async fn stat(&self, p: &str) -> Res<Option<Entry>> {
        let name = rpath::name(p).to_owned();
        match self {
            Fs::Pc => {
                if p == "/" {
                    return Ok(Some(Entry { dir: true, ..Entry::default() }));
                }
                let w = to_windows(p);
                blocking(move || match std::fs::metadata(w) {
                    Ok(m) => Ok(Some(local_entry(name, &m, false))),
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(None),
                    Err(e) => Err(e),
                })
                .await
            }
            Fs::Server(l) => match Self::sftp(l).await?.metadata(p).await {
                Ok(a) => Ok(Some(remote_entry(name, &a))),
                Err(e) if missing(&e) => Ok(None),
                Err(e) => Err(sftp_error(&e)),
            },
        }
    }
    /// Like `stat`, but a broken link still counts as something being there.
    pub async fn taken(&self, p: &str) -> Res<bool> {
        match self {
            Fs::Pc => {
                let w = to_windows(p);
                blocking(move || Ok(std::fs::symlink_metadata(w).is_ok())).await
            }
            Fs::Server(l) => match Self::sftp(l).await?.symlink_metadata(p).await {
                Ok(_) => Ok(true),
                Err(e) if missing(&e) => Ok(false),
                Err(e) => Err(sftp_error(&e)),
            },
        }
    }

    pub async fn make_dir(&self, p: &str) -> Res<()> {
        match self {
            Fs::Pc => {
                let w = to_windows(p);
                blocking(move || std::fs::create_dir(w)).await
            }
            Fs::Server(l) => Self::sftp(l).await?.create_dir(p).await.map_err(|e| sftp_error(&e)),
        }
    }
    pub async fn make_file(&self, p: &str) -> Res<()> {
        match self {
            Fs::Pc => {
                let w = to_windows(p);
                blocking(move || std::fs::File::create_new(w).map(drop)).await
            }
            Fs::Server(l) => {
                let how = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
                let f = Self::sftp(l).await?.open_with_flags(p, how).await.map_err(|e| sftp_error(&e))?;
                f.close().await.map_err(io_error)
            }
        }
    }

    /// Never replaces something that is already there.
    pub async fn rename(&self, from: &str, to: &str) -> Res<()> {
        let case_only = self.is_pc() && from.eq_ignore_ascii_case(to);
        if !case_only && self.taken(to).await? {
            return Err(format!("{} already exists here.", rpath::name(to)));
        }
        match self {
            Fs::Pc => {
                let (a, b) = (to_windows(from), to_windows(to));
                blocking(move || std::fs::rename(a, b)).await
            }
            Fs::Server(l) => Self::sftp(l).await?.rename(from, to).await.map_err(|e| sftp_error(&e)),
        }
    }

    /// Deletes a file, or a folder with everything in it. Links are removed, never followed.
    pub async fn delete(&self, p: &str) -> Res<()> {
        if rpath::parts(p).len() < if self.is_pc() { 2 } else { 1 } {
            return Err("That can't be deleted.".into());
        }
        match self {
            Fs::Pc => {
                let w = to_windows(p);
                blocking(move || {
                    let m = std::fs::symlink_metadata(&w)?;
                    if m.is_dir() {
                        std::fs::remove_dir_all(&w)
                    } else {
                        std::fs::remove_file(&w).or_else(|_| std::fs::remove_dir(&w)) // Folder links need this.
                    }
                })
                .await
            }
            Fs::Server(l) => {
                let (live, s) = (Self::live(l)?, Self::sftp(l).await?);
                let m = s.symlink_metadata(p).await.map_err(|e| sftp_error(&e))?;
                if !m.file_type().is_dir() {
                    return s.remove_file(p).await.map_err(|e| sftp_error(&e));
                }
                if rpath::plain(p) && live.probe().await.posix {
                    let (code, _, err) = live.exec(&format!("rm -rf -- {}", rpath::quote(p))).await?;
                    return if code == 0 { Ok(()) } else { Err(first_line(&err)) };
                }
                delete_tree(&s, p.to_owned()).await
            }
        }
    }

    pub async fn read_from(&self, p: &str, at: u64) -> Res<Reader> {
        match self {
            Fs::Pc => {
                let mut f = tokio::fs::File::open(to_windows(p)).await.map_err(io_error)?;
                f.seek(SeekFrom::Start(at)).await.map_err(io_error)?;
                Ok(Box::new(f))
            }
            Fs::Server(l) => {
                let mut f = Self::sftp(l).await?.open(p).await.map_err(|e| sftp_error(&e))?;
                f.seek(SeekFrom::Start(at)).await.map_err(io_error)?;
                Ok(Box::new(f))
            }
        }
    }
    /// Starts at `at`, keeping what is before it. Zero empties the file first.
    pub async fn write_from(&self, p: &str, at: u64) -> Res<Writer> {
        match self {
            Fs::Pc => {
                let mut f = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(at == 0)
                    .open(to_windows(p))
                    .await
                    .map_err(io_error)?;
                f.seek(SeekFrom::Start(at)).await.map_err(io_error)?;
                Ok(Box::new(f))
            }
            Fs::Server(l) => {
                let mut how = OpenFlags::WRITE | OpenFlags::CREATE;
                if at == 0 {
                    how |= OpenFlags::TRUNCATE;
                }
                let mut f = Self::sftp(l).await?.open_with_flags(p, how).await.map_err(|e| sftp_error(&e))?;
                f.seek(SeekFrom::Start(at)).await.map_err(io_error)?;
                Ok(Box::new(f))
            }
        }
    }

    /// The size of an unfinished copy. A link counts as nothing, since someone else may have put it there.
    pub async fn part_size(&self, p: &str) -> Res<u64> {
        match self {
            Fs::Pc => {
                let w = to_windows(p);
                blocking(move || Ok(std::fs::symlink_metadata(w).ok().filter(|m| m.is_file()).map_or(0, |m| m.len()))).await
            }
            Fs::Server(l) => match Self::sftp(l).await?.symlink_metadata(p).await {
                Ok(m) if m.file_type().is_symlink() => Ok(0),
                Ok(m) => Ok(m.size.unwrap_or(0)),
                Err(e) if missing(&e) => Ok(0),
                Err(e) => Err(sftp_error(&e)),
            },
        }
    }
    /// Carries on with an unfinished copy, or starts one: always a new file, never through a link,
    /// and from the first moment readable only by those who may read the finished one.
    pub async fn write_part(&self, p: &str, at: u64, mode: Option<u32>) -> Res<Writer> {
        if at > 0 {
            return self.write_from(p, at).await;
        }
        match self {
            Fs::Pc => {
                let w = to_windows(p);
                let _ = tokio::fs::remove_file(&w).await;
                Ok(Box::new(tokio::fs::File::create_new(w).await.map_err(io_error)?))
            }
            Fs::Server(l) => {
                let s = Self::sftp(l).await?;
                let _ = s.remove_file(p).await;
                let mut a = FileAttributes::empty();
                a.permissions = mode.map(|m| m | 0o200);
                let how = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
                Ok(Box::new(s.open_with_flags_and_attributes(p, how, a).await.map_err(|e| sftp_error(&e))?))
            }
        }
    }

    /// Where a write to `p` really lands, so copying onto a link changes the file behind it.
    pub async fn behind_link(&self, p: &str) -> String {
        if let Fs::Server(l) = self
            && let Ok(s) = Self::sftp(l).await
            && s.symlink_metadata(p).await.is_ok_and(|m| m.file_type().is_symlink())
            && let Ok(real) = s.canonicalize(p).await
        {
            return real.to_string_lossy().into_owned();
        }
        p.to_owned()
    }

    /// Puts a finished part file in place of `to`.
    pub async fn finish(&self, part: &str, to: &str, mode: Option<u32>, mtime: u64) -> Res<()> {
        match self {
            Fs::Pc => {
                let (a, b) = (to_windows(part), to_windows(to));
                blocking(move || {
                    if mtime > 0 {
                        let f = std::fs::File::options().write(true).open(&a)?;
                        let _ = f.set_modified(UNIX_EPOCH + Duration::from_secs(mtime));
                    }
                    std::fs::rename(a, b)
                })
                .await
            }
            Fs::Server(l) => {
                let s = Self::sftp(l).await?;
                let mut a = FileAttributes::empty();
                a.permissions = mode.filter(|m| *m > 0);
                a.mtime = u32::try_from(mtime).ok().filter(|t| *t > 0);
                a.atime = a.mtime;
                // Some servers refuse this; the copy itself is still good.
                let _ = s.set_metadata(part, a).await;
                match s.posix_rename(part, to).await {
                    Ok(true) => Ok(()),
                    Ok(false) => {
                        let _ = s.remove_file(to).await; // Plain rename can't replace.
                        s.rename(part, to).await.map_err(|e| sftp_error(&e))
                    }
                    Err(e) => Err(sftp_error(&e)),
                }
            }
        }
    }

    /// Reads a whole small file, for editing. Fails beyond `limit`, whatever size the server claimed.
    pub async fn read_all(&self, p: &str, limit: u64) -> Res<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        let mut v = vec![];
        self.read_from(p, 0).await?.take(limit + 1).read_to_end(&mut v).await.map_err(io_error)?;
        if v.len() as u64 > limit { Err("This file is too large to edit. Download it instead.".into()) } else { Ok(v) }
    }
    /// Writes into the existing file, so its owner, permissions and links stay as they are.
    pub async fn write_all(&self, p: &str, bytes: &[u8]) -> Res<()> {
        let mut w = self.write_from(p, 0).await?;
        w.write_all(bytes).await.map_err(io_error)?;
        w.flush().await.map_err(io_error)?;
        w.shutdown().await.map_err(io_error)
    }
}

pub fn first_line(err: &str) -> String {
    let l = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("The server refused.").trim();
    // "rm: cannot remove 'x': Permission denied" reads better without the program's name.
    l.split_once(": ").filter(|(a, _)| a.len() < 8).map_or(l, |(_, b)| b).to_owned()
}

fn delete_tree(s: &SftpSession, p: String) -> std::pin::Pin<Box<dyn Future<Output = Res<()>> + Send + '_>> {
    Box::pin(async move {
        for e in s.read_dir(p.as_str()).await.map_err(|e| sftp_error(&e))? {
            let child = rpath::join(&p, &e.file_name().to_string_lossy());
            if e.file_type().is_dir() {
                delete_tree(s, child).await?;
            } else {
                s.remove_file(child).await.map_err(|e| sftp_error(&e))?;
            }
        }
        s.remove_dir(p).await.map_err(|e| sftp_error(&e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drives_of_this_pc_are_followed() {
        for ok in ["/C:", "/C:/", "/d:/work/x"] {
            assert!(on_a_drive(ok), "{ok}");
        }
        for bad in [r"\\evil\share", r"\\?\UNC\evil\share", r"\\.\pipe\x", "//evil/share", r"\??\UNC\evil\s"] {
            assert!(!on_a_drive(&from_windows(bad)), "{bad}");
        }
        for bad in ["/UNC/evil/share", "//evil/share", "/", "", "/home/me", "/C:evil"] {
            assert!(!on_a_drive(bad), "{bad}");
        }
    }

    #[test]
    fn windows_paths_round_trip() {
        for (w, p) in [(r"C:\Users\me", "/C:/Users/me"), (r"C:\", "/C:"), (r"\\nas\share\a", "/UNC/nas/share/a")] {
            assert_eq!(from_windows(w), p);
            assert_eq!(to_windows(p), PathBuf::from(w));
        }
    }

    #[test]
    fn error_text() {
        assert_eq!(first_line("rm: cannot remove 'x': Permission denied\n"), "cannot remove 'x': Permission denied");
        assert_eq!(first_line(""), "The server refused.");
    }

    #[tokio::test]
    async fn this_pc() {
        let d = crate::store::temp_data().0;
        let root = from_windows(&d.to_string_lossy());
        let f = Fs::Pc;
        f.make_dir(&rpath::join(&root, "sub")).await.unwrap();
        f.make_file(&rpath::join(&root, "a.txt")).await.unwrap();
        assert!(f.make_file(&rpath::join(&root, "a.txt")).await.is_err());
        f.write_all(&rpath::join(&root, "a.txt"), b"hello").await.unwrap();
        assert!(f.rename(&rpath::join(&root, "a.txt"), &rpath::join(&root, "sub")).await.is_err());
        f.rename(&rpath::join(&root, "a.txt"), &rpath::join(&root, "A.txt")).await.unwrap();
        let mut l = f.list(&root).await.unwrap();
        l.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!((l[0].name.as_str(), l[0].size, l[1].dir), ("A.txt", 5, true));
        assert!(f.stat(&rpath::join(&root, "nope")).await.unwrap().is_none());
        assert!(f.list("/").await.unwrap().iter().any(|e| e.name == "C:"));
        assert!(f.delete("/C:").await.is_err());
        f.delete(&root).await.unwrap();
        assert!(!d.exists());
    }
}
