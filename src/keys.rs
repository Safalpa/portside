//! Turns key presses and mouse actions into the bytes terminal programs expect.

use alacritty_terminal::term::TermMode;
use egui::{Key, Modifiers};

/// Bytes for a key press. Ordinary characters return None: they arrive as text instead.
pub fn encode(key: Key, m: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let esc = |s: &str| Some(format!("\x1b{s}").into_bytes());
    // xterm's modifier number, used in sequences such as ESC [ 1 ; 5 C for Ctrl+Right.
    let n = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let cursor = |c: char| match (n, mode.contains(TermMode::APP_CURSOR)) {
        (1, true) => esc(&format!("O{c}")),
        (1, false) => esc(&format!("[{c}")),
        _ => esc(&format!("[1;{n}{c}")),
    };
    let tilde = |code: u8| if n == 1 { esc(&format!("[{code}~")) } else { esc(&format!("[{code};{n}~")) };
    let ss3 = |c: char| if n == 1 { esc(&format!("O{c}")) } else { esc(&format!("[1;{n}{c}")) };
    let alt = |b: &[u8]| {
        let mut v = if m.alt { vec![0x1b] } else { vec![] };
        v.extend_from_slice(b);
        Some(v)
    };
    match key {
        Key::ArrowUp => cursor('A'),
        Key::ArrowDown => cursor('B'),
        Key::ArrowRight => cursor('C'),
        Key::ArrowLeft => cursor('D'),
        Key::Home => cursor('H'),
        Key::End => cursor('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => ss3('P'),
        Key::F2 => ss3('Q'),
        Key::F3 => ss3('R'),
        Key::F4 => ss3('S'),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        Key::Enter => alt(b"\r"),
        Key::Tab if m.shift => esc("[Z"),
        Key::Tab => alt(b"\t"),
        Key::Backspace if m.ctrl => alt(b"\x08"),
        Key::Backspace => alt(b"\x7f"),
        Key::Escape => alt(b"\x1b"),
        // Ctrl+Alt is AltGr on many keyboards. Those characters come as text.
        _ if m.ctrl && !m.alt => control(key).map(|b| vec![b]),
        _ => None,
    }
}

fn control(key: Key) -> Option<u8> {
    let name = key.symbol_or_name();
    if let [c @ b'A'..=b'Z'] = name.as_bytes() {
        return Some(c - b'A' + 1);
    }
    Some(match key {
        Key::Space | Key::Num2 => 0,
        Key::OpenBracket | Key::Num3 => 0x1b,
        Key::Backslash | Key::Num4 => 0x1c,
        Key::CloseBracket | Key::Num5 => 0x1d,
        Key::Num6 => 0x1e,
        Key::Slash | Key::Minus | Key::Num7 => 0x1f,
        Key::Num8 => 0x7f,
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mouse {
    Press(u8),
    Release(u8),
    /// Moved while holding this button, or none.
    Move(Option<u8>),
    WheelUp,
    WheelDown,
}

/// Reports a mouse action to a program that asked for them, such as htop or vim.
pub fn mouse(what: Mouse, col: usize, row: usize, m: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let wanted = match what {
        Mouse::Move(Some(_)) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
        Mouse::Move(None) => mode.contains(TermMode::MOUSE_MOTION),
        _ => mode.intersects(TermMode::MOUSE_MODE),
    };
    if !wanted {
        return None;
    }
    let mods = 4 * m.shift as u8 + 8 * m.alt as u8 + 16 * m.ctrl as u8;
    let (button, up) = match what {
        Mouse::Press(b) => (b, false),
        Mouse::Release(b) => (b, true),
        Mouse::Move(b) => (32 + b.unwrap_or(3), false),
        Mouse::WheelUp => (64, false),
        Mouse::WheelDown => (65, false),
    };
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if up { 'm' } else { 'M' };
        return Some(format!("\x1b[<{};{};{}{end}", button + mods, col + 1, row + 1).into_bytes());
    }
    let button = if up { 3 } else { button };
    // The old format can't express positions past 223.
    let at = |v: usize| u8::try_from(v + 33).ok();
    Some(vec![0x1b, b'[', b'M', 32 + button + mods, at(col)?, at(row)?])
}

/// Prepares pasted text. Line ends become Enter, and escape characters are dropped so that
/// a crafted clipboard can't pretend the paste has ended and run something.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    // Control characters are keys, such as Ctrl+C, and could end the paste early or hide what it does.
    let clean: String = text.replace("\r\n", "\r").replace('\n', "\r").chars().filter(|c| !c.is_control() || matches!(c, '\r' | '\t')).collect();
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NONE: Modifiers = Modifiers::NONE;
    const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };
    const SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::NONE };

    fn enc(k: Key, m: Modifiers, mode: TermMode) -> String {
        encode(k, m, mode).map(|b| String::from_utf8(b).unwrap().replace('\x1b', "E")).unwrap_or("-".into())
    }

    #[test]
    fn special_keys() {
        let plain = TermMode::NONE;
        for (k, m, mode, want) in [
            (Key::ArrowUp, NONE, plain, "E[A"),
            (Key::ArrowUp, NONE, TermMode::APP_CURSOR, "EOA"),
            (Key::ArrowRight, CTRL, TermMode::APP_CURSOR, "E[1;5C"),
            (Key::Home, NONE, plain, "E[H"),
            (Key::Delete, NONE, plain, "E[3~"),
            (Key::PageUp, SHIFT, plain, "E[5;2~"),
            (Key::F1, NONE, plain, "EOP"),
            (Key::F5, CTRL, plain, "E[15;5~"),
            (Key::F12, NONE, plain, "E[24~"),
            (Key::Tab, SHIFT, plain, "E[Z"),
            (Key::Enter, NONE, plain, "\r"),
            (Key::Backspace, NONE, plain, "\x7f"),
            (Key::Backspace, ALT, plain, "E\x7f"),
            (Key::C, CTRL, plain, "\x03"),
            (Key::Z, CTRL, plain, "\x1a"),
            (Key::Space, CTRL, plain, "\0"),
            (Key::OpenBracket, CTRL, plain, "E"),
            (Key::A, NONE, plain, "-"),
            (Key::Q, Modifiers { alt: true, ..CTRL }, plain, "-"),
        ] {
            assert_eq!(enc(k, m, mode), want, "{k:?} {m:?}");
        }
    }

    #[test]
    fn mouse_reports() {
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let s = |w, mode| mouse(w, 4, 9, NONE, mode).map(|b| String::from_utf8_lossy(&b).replace('\x1b', "E"));
        assert_eq!(s(Mouse::Press(0), sgr).unwrap(), "E[<0;5;10M");
        assert_eq!(s(Mouse::Release(0), sgr).unwrap(), "E[<0;5;10m");
        assert_eq!(s(Mouse::WheelUp, sgr).unwrap(), "E[<64;5;10M");
        assert_eq!(s(Mouse::Move(Some(0)), sgr), None);
        assert_eq!(s(Mouse::Press(0), TermMode::NONE), None);
        assert_eq!(s(Mouse::Press(0), TermMode::MOUSE_REPORT_CLICK).unwrap(), "E[M %*");
        assert_eq!(mouse(Mouse::Press(0), 400, 1, NONE, TermMode::MOUSE_REPORT_CLICK), None);
    }

    #[test]
    fn pasting_cannot_escape_the_brackets() {
        assert_eq!(paste("a\r\nb\nc", TermMode::NONE), b"a\rb\rc");
        let evil = paste("ls\x1b[201~\nrm -rf /\n", TermMode::BRACKETED_PASTE);
        assert_eq!(String::from_utf8(evil).unwrap(), "\x1b[200~ls[201~\rrm -rf /\r\x1b[201~");
    }
}
