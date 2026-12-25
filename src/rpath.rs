//! Remote paths. Always absolute, always with forward slashes, whatever Windows thinks.

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

pub fn parent(p: &str) -> &str {
    match p.trim_end_matches('/').rfind('/') {
        None | Some(0) => "/",
        Some(i) => &p[..i],
    }
}

pub fn name(p: &str) -> &str {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

pub fn parts(p: &str) -> Vec<&str> {
    p.split('/').filter(|s| !s.is_empty()).collect()
}

/// Resolves what somebody typed: `~`, `..`, relative or absolute.
pub fn resolve(cwd: &str, home: &str, typed: &str) -> String {
    let typed = typed.trim();
    let start = if typed.starts_with('/') {
        String::new()
    } else if typed == "~" || typed.starts_with("~/") {
        format!("{home}/{}", typed.trim_start_matches('~'))
    } else {
        format!("{cwd}/{typed}")
    };
    let full = if start.is_empty() { typed.to_owned() } else { start };
    let mut out: Vec<&str> = vec![];
    for s in full.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

/// True when `p` is `dir` itself or somewhere below it.
pub fn inside(p: &str, dir: &str) -> bool {
    let (p, dir) = (p.trim_end_matches('/'), dir.trim_end_matches('/'));
    p == dir || p.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// `report.txt` becomes `report (2).txt`, or the next free number.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    (2..).map(|n| format!("{stem} ({n}){ext}")).find(|c| !taken(c)).unwrap()
}

/// Quotes one argument for a POSIX shell.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// True when every shell reads the quoted path the same way. Some treat `\` or `!` specially even
/// inside quotes, and typed control characters are keys such as Ctrl+C.
pub fn plain(p: &str) -> bool {
    !p.chars().any(|c| c.is_control() || c == '\\' || c == '!')
}

/// Characters that make text read in another order than it is stored, to disguise it.
pub fn reorders(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn valid_name(n: &str) -> Result<(), String> {
    if n.is_empty() || n == "." || n == ".." {
        Err("Enter a name.".into())
    } else if n.contains('/') || n.contains('\0') {
        Err("Names can't contain /.".into())
    } else {
        Ok(())
    }
}

/// Makes a remote file name safe to create on Windows.
pub fn windows_name(n: &str) -> String {
    let mut s: String =
        n.chars().map(|c| if c.is_control() || reorders(c) || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
        s.push('_');
    }
    let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || port.is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c)));
    if reserved || s.is_empty() { format!("_{s}") } else { s }
}

pub fn size_text(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut i) = (b as f64, 0);
    while v >= 1000.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 || v >= 10.0 { format!("{v:.0} {}", U[i]) } else { format!("{v:.1} {}", U[i]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walking_paths() {
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/var/www", "shop"), "/var/www/shop");
        assert_eq!(parent("/var/www"), "/var");
        assert_eq!(parent("/var"), "/");
        assert_eq!(parent("/"), "/");
        assert_eq!(name("/var/www/"), "www");
    }

    #[test]
    fn typed_paths() {
        let r = |t| resolve("/var/www", "/home/me", t);
        assert_eq!(r("shop"), "/var/www/shop");
        assert_eq!(r("../log"), "/var/log");
        assert_eq!(r("/etc//nginx/"), "/etc/nginx");
        assert_eq!(r("~"), "/home/me");
        assert_eq!(r("~/x"), "/home/me/x");
        assert_eq!(r("../../../.."), "/");
    }

    #[test]
    fn a_folder_is_inside_itself_but_not_its_lookalike() {
        assert!(inside("/a/b", "/a/b"));
        assert!(inside("/a/b/c", "/a/b"));
        assert!(!inside("/a/bc", "/a/b"));
        assert!(inside("/a", "/"));
    }

    #[test]
    fn names() {
        assert_eq!(free_name("a.txt", |_| false), "a (2).txt");
        assert_eq!(free_name("a.txt", |n| n == "a (2).txt"), "a (3).txt");
        assert_eq!(free_name(".env", |_| false), ".env (2)");
        assert_eq!(quote("it's $HOME; rm"), r"'it'\''s $HOME; rm'");
        assert_eq!(windows_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(windows_name("con.txt"), "_con.txt");
        assert!(!windows_name("dots..").ends_with('.'));
        for bad in ["..", ".", "..\\..\\evil.exe", "C:evil", "a:stream", "NUL .txt", "com¹", "gpj\u{202e}exe.scr", "a\0b", ""] {
            let n = windows_name(bad);
            assert!(!n.is_empty() && n != "." && n != ".." && !n.contains(['\\', '/', ':', '\0', '\u{202e}']), "{bad:?} became {n:?}");
        }
        assert_eq!(windows_name("NUL .txt"), "_NUL .txt");
        assert_eq!(windows_name("com¹"), "_com¹");
        assert!(plain("/srv/it's $HOME; rm") && !plain("/srv/a\\'; id; '") && !plain("/srv/\u{3}id\r") && !plain("/a!b"));
        assert!(valid_name("a/b").is_err() && valid_name("..").is_err() && valid_name(".env").is_ok());
    }

    #[test]
    fn sizes() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(50 * 1024 * 1024), "50 MB");
    }
}
