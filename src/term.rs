//! One terminal screen: text, colours, scrollback, selection and search.

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config, Term, TermMode, search::RegexIter, search::RegexSearch},
    vte::ansi::{Processor, Rgb},
};
use parking_lot::Mutex;
use std::ops::RangeInclusive;
use std::sync::Arc;

pub type Match = RangeInclusive<Point>;
const HISTORY: usize = 20_000;
const MAX_MATCHES: usize = 9_999;

#[derive(Clone, Default)]
pub struct Proxy(Arc<Mutex<Vec<Event>>>);
impl EventListener for Proxy {
    fn send_event(&self, e: Event) {
        self.0.lock().push(e);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// What a chunk of output asked for besides changing the screen.
#[derive(Default)]
pub struct Fed {
    /// To send back, such as answers to "where is the cursor?".
    pub reply: Vec<u8>,
    /// Text a program put on the clipboard.
    pub copy: Option<String>,
}

pub struct Terminal {
    pub term: Term<Proxy>,
    proxy: Proxy,
    parser: Processor,
    size: Size,
    osc: OscWatch,
    /// The folder the shell last announced, if it announces it at all.
    pub announced: Option<String>,
    pub title: Option<String>,
    find: Option<Find>,
}

struct Find {
    query: String,
    regex: RegexSearch,
    all: Vec<Match>,
    current: usize,
    stale: bool,
}

impl Terminal {
    pub fn new(size: Size) -> Terminal {
        let proxy = Proxy::default();
        let config = Config { scrolling_history: HISTORY, ..Config::default() };
        Terminal {
            term: Term::new(config, &size, proxy.clone()),
            proxy,
            parser: Processor::new(),
            size,
            osc: OscWatch::default(),
            announced: None,
            title: None,
            find: None,
        }
    }

    pub fn size(&self) -> Size {
        self.size
    }
    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Fed {
        self.parser.advance(&mut self.term, bytes);
        if let Some(dir) = self.osc.scan(bytes) {
            self.announced = Some(dir);
        }
        if let Some(f) = &mut self.find {
            f.stale = true;
        }
        let mut fed = Fed::default();
        for e in std::mem::take(&mut *self.proxy.0.lock()) {
            match e {
                Event::PtyWrite(s) => fed.reply.extend(s.into_bytes()),
                Event::ClipboardStore(_, s) => fed.copy = Some(s),
                Event::Title(t) => self.title = Some(t),
                Event::ResetTitle => self.title = None,
                Event::ColorRequest(i, f) => {
                    let (r, g, b) = crate::ui::theme::terminal_rgb(i);
                    fed.reply.extend(f(Rgb { r, g, b }).into_bytes());
                }
                Event::TextAreaSizeRequest(f) => {
                    let s = WindowSize { num_lines: self.size.rows as u16, num_cols: self.size.cols as u16, cell_width: 8, cell_height: 18 };
                    fed.reply.extend(f(s).into_bytes());
                }
                _ => {}
            }
        }
        fed
    }

    /// Prints a line of the app's own, such as "Connection lost".
    pub fn note(&mut self, text: &str) {
        // Leave the full-screen view a dead program was using, and reset its odd modes.
        self.feed(b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b[?25h\x1b[0m");
        let start = if self.term.grid().cursor.point.column.0 > 0 { "\r\n" } else { "" };
        self.feed(format!("{start}\x1b[2m{}\x1b[0m\r\n", text.replace('\x1b', "")).as_bytes());
    }

    pub fn resize(&mut self, size: Size) -> bool {
        if size == self.size || size.cols < 2 || size.rows < 1 {
            return false;
        }
        self.size = size;
        self.term.resize(size);
        if let Some(f) = &mut self.find {
            f.stale = true;
        }
        true
    }

    // Scrolling
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }
    pub fn scroll_page(&mut self, up: bool) {
        self.term.scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }
    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }
    /// Lines above the view, and lines of history altogether.
    pub fn scroll_state(&self) -> (usize, usize) {
        (self.term.grid().display_offset(), self.term.grid().history_size())
    }
    pub fn scroll_to(&mut self, offset: usize) {
        let now = self.term.grid().display_offset() as i32;
        self.scroll(offset as i32 - now);
    }

    // Selection. Rows count from the top of what is on screen.
    pub fn at(&self, row: usize, col: usize) -> Point {
        let line = row.min(self.size.rows - 1) as i32 - self.term.grid().display_offset() as i32;
        Point::new(Line(line), Column(col.min(self.size.cols - 1)))
    }
    pub fn select(&mut self, kind: SelectionType, row: usize, col: usize, side: Side) {
        self.term.selection = Some(Selection::new(kind, self.at(row, col), side));
    }
    pub fn select_to(&mut self, row: usize, col: usize, side: Side) {
        let p = self.at(row, col);
        if let Some(s) = &mut self.term.selection {
            s.update(p, side);
        }
    }
    pub fn select_all(&mut self) {
        let top = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        let mut s = Selection::new(SelectionType::Simple, top, Side::Left);
        s.update(end, Side::Right);
        self.term.selection = Some(s);
    }
    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }
    pub fn selected(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    // Search
    pub fn search(&mut self, query: &str) {
        if self.find.as_ref().is_some_and(|f| f.query == query) {
            return;
        }
        self.find = None;
        if query.is_empty() {
            return;
        }
        let Ok(regex) = RegexSearch::new(&escape(query)) else { return };
        self.find = Some(Find { query: query.to_owned(), regex, all: vec![], current: 0, stale: true });
        self.refresh_search();
        if let Some(f) = &mut self.find {
            f.current = f.all.len().saturating_sub(1); // The newest is usually the one wanted.
        }
        self.show_current();
    }
    pub fn search_step(&mut self, forward: bool) {
        self.refresh_search();
        if let Some(f) = &mut self.find
            && !f.all.is_empty()
        {
            let n = f.all.len();
            f.current = (f.current + if forward { 1 } else { n - 1 }) % n;
        }
        self.show_current();
    }
    /// The current match counted from 1, and how many there are.
    pub fn search_count(&self) -> (usize, usize) {
        self.find.as_ref().map_or((0, 0), |f| (if f.all.is_empty() { 0 } else { f.current + 1 }, f.all.len()))
    }
    /// Matches touching the screen, and which one is current.
    pub fn visible_matches(&mut self) -> Vec<(Match, bool)> {
        self.refresh_search();
        let Some(f) = &self.find else { return vec![] };
        let top = Line(-(self.term.grid().display_offset() as i32));
        let bottom = top + self.size.rows;
        let from = f.all.partition_point(|m| m.end().line < top);
        let seen = f.all[from..].iter().take_while(|m| m.start().line < bottom);
        seen.enumerate().map(|(i, m)| (m.clone(), from + i == f.current)).collect()
    }
    fn refresh_search(&mut self) {
        let Some(f) = self.find.as_mut().filter(|f| f.stale) else { return };
        let start = Point::new(self.term.topmost_line(), Column(0));
        let end = Point::new(self.term.bottommost_line(), self.term.last_column());
        f.all = RegexIter::new(start, end, Direction::Right, &self.term, &mut f.regex).take(MAX_MATCHES).collect();
        f.current = f.current.min(f.all.len().saturating_sub(1));
        f.stale = false;
    }
    fn show_current(&mut self) {
        if let Some(m) = self.find.as_ref().and_then(|f| f.all.get(f.current)) {
            let p = *m.start();
            self.term.scroll_to_point(p);
        }
    }
}

fn escape(q: &str) -> String {
    q.chars().flat_map(|c| (!c.is_alphanumeric() && c.is_ascii() && c != ' ').then_some('\\').into_iter().chain([c])).collect()
}

/// Finds OSC 7 (`ESC ] 7 ; file://host/path`) and OSC 9;9 (Windows shells) in the output,
/// even when split across chunks.
#[derive(Default)]
struct OscWatch {
    state: u8, // 0 outside, 1 after ESC, 2 inside, 3 inside after ESC
    buf: Vec<u8>,
}

impl OscWatch {
    fn scan(&mut self, bytes: &[u8]) -> Option<String> {
        // Nearly all output has no OSC, so skip it quickly.
        if self.state == 0 && !bytes.contains(&0x1b) {
            return None;
        }
        let mut found = None;
        for &b in bytes {
            match (self.state, b) {
                (0, 0x1b) => self.state = 1,
                (0, _) => {}
                (1, b']') => {
                    self.state = 2;
                    self.buf.clear();
                }
                (1, 0x1b) => {}
                (1, _) => self.state = 0,
                (2, 0x07) | (3, b'\\') => {
                    self.state = 0;
                    found = folder_in(&self.buf).or(found);
                }
                (2, 0x1b) => self.state = 3,
                (3, _) => self.state = 0,
                _ if self.buf.len() < 4096 => self.buf.push(b),
                _ => self.state = 0,
            }
        }
        found
    }
}

fn folder_in(osc: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(osc).ok()?;
    if let Some(p) = s.strip_prefix("9;9;") {
        return Some(crate::files::from_windows(p.trim_matches('"')));
    }
    let rest = s.strip_prefix("7;file://")?;
    let path = &rest[rest.find('/')?..];
    let (mut out, b, mut i) = (vec![], path.as_bytes(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| path.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term() -> Terminal {
        Terminal::new(Size { cols: 20, rows: 4 })
    }
    fn line(t: &Terminal, row: i32) -> String {
        let g = t.term.grid();
        (0..20).map(|c| g[Line(row)][Column(c)].c).collect::<String>().trim_end().to_owned()
    }

    #[test]
    fn output_scrollback_and_replies() {
        let mut t = term();
        t.feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        assert_eq!((line(&t, 0), line(&t, 3), line(&t, -1)), ("two".into(), "five".into(), "one".into()));
        assert_eq!(t.scroll_state(), (0, 1));
        t.scroll(5);
        assert_eq!(t.scroll_state(), (1, 1));
        t.scroll_to_bottom();
        assert_eq!(t.feed(b"\x1b[6n").reply, b"\x1b[4;5R");
        assert_eq!(t.feed(b"\x1b]52;c;aGk=\x07").copy.unwrap(), "hi");
        t.feed(b"\x1b]0;my title\x07");
        assert_eq!(t.title.as_deref(), Some("my title"));
    }

    #[test]
    fn selecting() {
        let mut t = term();
        t.feed(b"hello big world\r\nnext");
        t.select(SelectionType::Simple, 0, 6, Side::Left);
        t.select_to(0, 8, Side::Right);
        assert_eq!(t.selected().unwrap(), "big");
        t.select(SelectionType::Semantic, 0, 12, Side::Left);
        assert_eq!(t.selected().unwrap(), "world");
        t.select_all();
        assert_eq!(t.selected().unwrap().trim_end(), "hello big world\nnext");
        t.clear_selection();
        assert_eq!(t.selected(), None);
    }

    #[test]
    fn searching_all_of_the_scrollback() {
        let mut t = term();
        for i in 0..50 {
            t.feed(format!("row {i} a.b\r\n").as_bytes());
        }
        t.search("a.b");
        assert_eq!(t.search_count(), (50, 50));
        t.search("aXb");
        assert_eq!(t.search_count(), (0, 0));
        t.search("row 7 ");
        assert_eq!(t.search_count(), (1, 1));
        assert!(t.scroll_state().0 > 30, "scrolled up to the match");
        assert_eq!(t.visible_matches().len(), 1);
        t.search("ROW 7"); // Capitals make it exact.
        assert_eq!(t.search_count().1, 0);
        t.search("row 1");
        assert_eq!(t.search_count(), (11, 11));
        t.search_step(true);
        assert_eq!(t.search_count().0, 1);
        t.search_step(false);
        assert_eq!(t.search_count().0, 11);
        t.feed(b"row 1 again");
        t.visible_matches();
        assert_eq!(t.search_count().1, 12);
        t.search("");
        assert_eq!(t.search_count(), (0, 0));
    }

    #[test]
    fn folder_announcements() {
        let mut t = term();
        t.feed(b"x\x1b]7;file://web/var/my%20");
        assert_eq!(t.announced, None);
        t.feed(b"site\x1b\\$ ");
        assert_eq!(t.announced.as_deref(), Some("/var/my site"));
        t.feed(b"\x1b]9;9;\"C:\\Users\\me\"\x07");
        assert_eq!(t.announced.as_deref(), Some("/C:/Users/me"));
        t.feed(b"\x1b]0;title\x07");
        assert_eq!(t.announced.as_deref(), Some("/C:/Users/me"));
    }

    #[test]
    fn notes_leave_full_screen_programs() {
        let mut t = term();
        t.feed(b"shell$ \x1b[?1049h\x1b[?1000hVIM");
        t.note("Connection lost");
        assert!(!t.mode().intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE));
        assert_eq!((line(&t, 0), line(&t, 1)), ("shell$".into(), "Connection lost".into()));
    }
}
