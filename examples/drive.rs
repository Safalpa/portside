//! Uses the app like a person would, against pretend servers, and checks what happens.
//! Run with: cargo run --example drive --features drive -- <folder for pictures> [part]

use egui::{Id, Key, Modifiers, Pos2, Rect, pos2, vec2};
use portside::store::{Auth, Book, Data, Host};
use portside::ssh::State;
use portside::testserver::TestServer;
use portside::ui::{App, drive::{Driver, Robot}};
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const BOTH: Modifiers = Modifiers { ctrl: true, shift: true, command: true, ..Modifiers::NONE };
/// Parts of the window, at the size the robot starts with.
const HOSTS: Rect = Rect { min: pos2(0.0, 88.0), max: pos2(229.0, 722.0) };
const MIDDLE: Rect = Rect { min: pos2(231.0, 43.0), max: pos2(1030.0, 770.0) };
const FILES: Rect = Rect { min: pos2(1036.0, 43.0), max: pos2(1355.0, 770.0) };

struct World {
    one: TestServer,
    two: TestServer,
    /// Only for the tour; otherwise the database is on the second server.
    three: Option<TestServer>,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let shots = std::path::PathBuf::from(args.next().expect("a folder for pictures"));
    let part = args.next().unwrap_or("look".into());
    std::fs::create_dir_all(&shots).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (one, two) = rt.block_on(async { (TestServer::start("web-01").await, TestServer::start("web-02").await) });
    let three = (part == "tour").then(|| rt.block_on(TestServer::start("db-primary")));
    for s in [&one, &two] {
        for f in ["current/index.html", "releases/1/app", "shared/config.yml", "deploy.sh", ".env", "nginx.conf"] {
            s.put(&format!("var/www/shop/{f}"), f.repeat(60).as_bytes());
        }
        s.canned.lock().insert("uptime".into(), " 09:21:40 up 41 days, load average: 0.18\n".into());
        s.canned.lock().insert("boxes".into(), "┌──────┬──────┐  ╭────╮  ╔════╗  ▁▂▃▄▅▆▇█\n│ name │ size │  │ hi │  ║ ok ║  ░░▒▒▓▓██\n├──────┼──────┤  ╰────╯  ╚════╝  ▏▎▍▌▋▊▉█\n│ a    │ 10   │  \x1b[1;31mred\x1b[0m \x1b[7mflip\x1b[0m \x1b[4munder\x1b[0m \x1b[3mslant\x1b[0m \x1b[48;5;24m blue \x1b[0m\n└──────┴──────┘  日本語 é ü ñ → ✓\n".into());
        s.canned.lock().insert("many".into(), (1..=200).map(|i| format!("line {i}\n")).collect());
    }
    one.put("var/www/shop/photos/a.jpg", &[1; 5000]);
    one.put("var/www/shop/photos/b.jpg", &[2; 9000]);

    // Hosts as they would be after a while of use.
    let data = Data(std::env::temp_dir().join(format!("portside-drive-{}", std::process::id())));
    std::fs::create_dir_all(&data.0).unwrap();
    let mut b = Book::default();
    let (p, t) = (b.add_folder("Production").unwrap(), b.add_folder("Testing").unwrap());
    let h = |s: &TestServer, name: &str, tag: &str, color, folder, user: &str| Host { id: 0, name: name.into(), tag: tag.into(), color, folder: Some(folder), keepalive: 30, ..s.host(user) };
    b.put_host(h(&one, "web-01", "web", 0, p, "deploy")).unwrap();
    b.put_host(h(&two, "web-02", "web", 1, p, "deploy")).unwrap();
    b.put_host(h(three.as_ref().unwrap_or(&two), "db-primary", "database", 2, p, "root")).unwrap();
    b.put_host(h(&one, "staging", "web", 3, t, "root")).unwrap();
    b.put_host(h(&two, "build-runner", "ci", 3, t, "twofa")).unwrap();
    if part == "attacks" {
        let key = data.path("key");
        let o = std::process::Command::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe").args(["-q", "-t", "ed25519", "-N", "my key phrase", "-f"]).arg(&key).output().unwrap();
        assert!(o.status.success());
        b.put_host(Host { auth: Auth::Key, key_path: key.to_string_lossy().into(), ..h(&one, "keyed", "", 0, t, "keyed") }).unwrap();
    }
    data.save("portside.json", &b).unwrap();

    let dir = data.0.clone();
    let world = World { one, two, three };
    let viewport = egui::ViewportBuilder::default().with_title("Portside robot").with_inner_size([1360.0, 800.0]).with_position([40.0, 40.0]).with_active(false).with_drag_and_drop(true);
    let options = eframe::NativeOptions { viewport, clipboard_shortcuts: false, ..Default::default() };
    eframe::run_native(
        "Portside robot",
        options,
        Box::new(move |cc| {
            let (driver, mut robot) = Driver::new(App::new(&cc.egui_ctx, data), &shots);
            std::thread::spawn(move || {
                robot.wait(600);
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &part[..] {
                    "look" => look(&mut robot, &world),
                    "hosts" => hosts(&mut robot, &world),
                    "form" => form(&mut robot, &world),
                    "splits" => splits(&mut robot, &world),
                    "terminal" => terminal(&mut robot, &world),
                    "local" => local(&mut robot, &world),
                    "files" => files(&mut robot, &world),
                    "copies" => copies(&mut robot, &world),
                    "dropped" => dropped(&mut robot, &world),
                    "vault" => vault(&mut robot, &world),
                    "edits" => edits(&mut robot, &world),
                    "helper" => helper(&mut robot, &world),
                    "small" => small(&mut robot, &world),
                    "attacks" => attacks(&mut robot, &world),
                    "tour" => tour(&mut robot, &world),
                    p => panic!("no part called {p}"),
                }));
                if r.is_err() {
                    robot.failed.push("the script itself".into());
                }
                println!("{part}: {} passed, {} failed {:?}", robot.passed, robot.failed.len(), robot.failed);
                robot.close();
                std::thread::sleep(Duration::from_millis(900));
                drop(world);
                std::process::exit(!robot.failed.is_empty() as i32);
            });
            Ok(Box::new(driver))
        }),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Logs in to a host by clicking it, trusting its key the first time.
fn connect(r: &mut Robot, name: &str) {
    let n = r.app(|a| a.tabs.len());
    let p = r.within(name, HOSTS);
    r.click_at(p);
    r.until("a new tab", |r| r.app(|a| a.tabs.len()) == n + 1);
    login(r);
}
fn login(r: &mut Robot) {
    r.until("a question", |r| r.sees("Trust and connect") || r.sees("Password for"));
    if r.sees("Trust and connect") {
        r.click("Trust and connect");
    }
    r.until_sees("Password for");
    r.text("secret");
    if r.sees("Remember it") {
        r.click("Remember it, encrypted on this PC");
    }
    r.click("Continue");
    r.until("a prompt", |r| !r.sees("Password for") && r.app(|a| a.live().and_then(|p| a.panes[&p].link().map(|l| l.state())) == Some(State::Ready)));
    r.wait(150);
}
/// The names in the hosts panel, from top to bottom.
fn listed(r: &Robot) -> Vec<String> {
    r.app(|a| {
        let mut v: Vec<String> = a.book.in_folder(None).iter().map(|h| h.name.clone()).collect();
        for f in &a.book.folders {
            v.push(format!("[{}]", f.name));
            v.extend(a.book.in_folder(Some(f.id)).iter().map(|h| h.name.clone()));
        }
        v
    })
}
fn asked(s: &TestServer, c: &str) -> usize {
    s.commands.lock().iter().filter(|x| *x == c).count()
}
fn host_at(r: &Robot, n: &str) -> Pos2 {
    r.within(n, HOSTS)
}
fn file_at(r: &Robot, n: &str) -> Pos2 {
    r.within(n, FILES)
}
/// The lists on the right: id, folder, server.
fn lists(r: &Robot) -> Vec<(u64, String, String)> {
    r.app(|a| a.lists_now())
}
fn tool(list: u64, name: &str) -> Id {
    Id::unique(("tools", list)).with(name)
}
fn pin(list: u64) -> Id {
    Id::unique(("files", list)).with("pin")
}
fn open_folder(r: &mut Robot, dir: &str) {
    r.click_at(pos2(600.0, 700.0));
    r.line(&format!("cd {dir}"));
    let d = dir.to_owned();
    r.until(dir, move |r| lists(r).iter().any(|l| l.1 == d));
    r.wait(100);
}

fn look(r: &mut Robot, _: &World) {
    r.shot("empty");
    r.click("web-01");
    r.until_sees("Trust and connect");
    r.shot("new-key");
    r.click("Trust and connect");
    r.until_sees("Password for");
    r.shot("password");
    r.text("secret");
    r.click("Remember it, encrypted on this PC");
    r.click("Continue");
    r.check("connects and shows a prompt", r.until_sees("deploy@web-01"));
    r.line("cd /var/www/shop");
    r.check("the file list follows the terminal", r.until_sees("nginx.conf"));
    r.line("boxes");
    r.wait(300);
    r.shot("terminal");
}

fn hosts(r: &mut Robot, w: &World) {
    let start = ["[Production]", "web-01", "web-02", "db-primary", "[Testing]", "staging", "build-runner"];
    r.check("hosts start in order", listed(r) == start);
    // Folders
    r.click("New folder");
    r.shot("new-folder");
    r.text("Clients");
    r.key(Key::Enter, NONE);
    r.check("a new folder takes the typed name", listed(r).last().unwrap() == "[Clients]" && r.sees("Empty. Drag hosts here."));
    r.carry(host_at(r, "web-02"), host_at(r, "Clients"));
    r.shot("dragging");
    r.let_go();
    r.check("dragging a host onto a folder moves it", listed(r)[5..] == ["build-runner", "[Clients]", "web-02"] || listed(r).ends_with(&["[Clients]".into(), "web-02".into()]));
    r.check("a move can be undone", r.sees("web-02 moved to Clients."));
    r.click("Undo");
    r.check("undo puts the host back", listed(r)[..7] == start);
    r.drag(host_at(r, "db-primary"), host_at(r, "web-01") - vec2(0.0, 8.0));
    r.check("dragging within a folder reorders", listed(r)[..4] == ["[Production]", "db-primary", "web-01", "web-02"]);
    r.drag(host_at(r, "Testing"), host_at(r, "Production") - vec2(0.0, 8.0));
    r.check("folders can be reordered", listed(r)[..4] == ["[Testing]", "staging", "build-runner", "[Production]"]);
    r.drag(host_at(r, "staging"), pos2(100.0, 700.0));
    r.check("dropping below the list moves a host out of its folder", listed(r)[0] == "staging");
    r.click("Undo");
    // Renaming
    r.right_at(host_at(r, "web-01"));
    r.shot("host-menu");
    r.click("Rename");
    r.text("shop");
    r.key(Key::Enter, NONE);
    r.check("rename from the menu", listed(r).contains(&"shop".into()));
    r.key(Key::F2, NONE);
    r.text("nope");
    r.key(Key::Escape, NONE);
    r.check("Esc leaves the name alone", listed(r).contains(&"shop".into()) && !r.sees("nope"));
    r.key(Key::F2, NONE);
    r.text("web-02");
    r.key(Key::Enter, NONE);
    r.check("two hosts can't share a name", listed(r).contains(&"shop".into()));
    r.key(Key::F2, NONE);
    r.text("web-01");
    r.key(Key::Enter, NONE);
    // Deleting
    r.key(Key::Delete, NONE);
    r.shot("delete-host");
    r.check("deleting asks", r.sees("Delete web-01?"));
    r.key(Key::Enter, NONE);
    r.check("Enter on that question cancels", listed(r).contains(&"web-01".into()) && !r.sees("Delete web-01?"));
    r.key(Key::Delete, NONE);
    r.click("Delete");
    r.check("delete removes the host", !listed(r).contains(&"web-01".into()));
    r.click("Undo");
    r.check("undo brings it back", listed(r).contains(&"web-01".into()));
    // Several at once
    r.hold(CTRL);
    r.click_at(host_at(r, "web-01"));
    r.click_at(host_at(r, "web-02"));
    r.hold(NONE);
    r.right_at(host_at(r, "web-02"));
    r.check("the menu speaks of both", r.sees("Delete 2 hosts") && r.sees("Open all 2 in tabs"));
    r.click("Move to folder");
    r.shot("move-menu");
    let p = r.find("Testing");
    r.click_at(p);
    r.check("both move", listed(r)[..5] == ["[Testing]", "staging", "build-runner", "web-01", "web-02"]);
    // Folder deleting
    r.right_at(host_at(r, "Testing"));
    r.click("Delete folder");
    r.shot("delete-folder");
    r.check("a full folder asks what to do", r.sees("Delete folder and 4 hosts") && r.sees("Keep the hosts"));
    r.click("Keep the hosts");
    r.check("kept hosts move to the top level", listed(r)[..4] == ["staging", "build-runner", "web-01", "web-02"]);
    r.click("Undo");
    r.right_at(host_at(r, "Testing"));
    r.click("Delete folder");
    r.click("Delete folder and 4 hosts");
    r.check("or go with it", listed(r) == ["[Production]", "db-primary", "[Clients]"]);
    r.click("Undo");
    // Folding, searching
    r.click_at(host_at(r, "Testing"));
    r.check("a folder folds", !r.sees_within("staging", HOSTS));
    r.click_at(host_at(r, "Testing"));
    r.click("Search, or type user@host");
    r.text("data");
    r.check("search looks at tags too", r.sees_within("db-primary", HOSTS) && !r.sees_within("web-01", HOSTS));
    r.key(Key::Escape, NONE);
    r.check("Esc clears the search", r.sees_within("web-01", HOSTS));
    // Quick connect
    r.key(Key::H, BOTH);
    r.text(&format!("deploy@127.0.0.1:{}", w.one.port));
    r.shot("quick");
    r.key(Key::Enter, NONE);
    r.check("quick connect opens a tab", r.app(|a| a.tabs.len()) == 1 && r.sees("Save this host"));
    login(r);
    r.check("quick connect logs in", r.sees("deploy@web-01"));
    r.click("Save this host");
    r.text("");
    r.shot("save-quick");
    r.click("Save");
    r.check("a quick host can be saved", listed(r)[0] == "127.0.0.1" && !r.sees("Save this host"));
    r.restart();
    r.check("changes survive a restart", listed(r).len() == 9);
}

fn form(r: &mut Robot, _: &World) {
    r.click("New host");
    r.shot("form");
    r.click("Save");
    r.check("an address is needed", r.sees("Enter the server address"));
    r.text("ann@10.0.0.9:2222");
    r.key(Key::Tab, NONE);
    r.check("a pasted address is taken apart", r.sees("10.0.0.9") && r.sees("ann") && r.sees("2222"));
    r.text("99999");
    r.click("Save");
    r.shot("form-error");
    r.check("a bad port is refused", r.sees("Port must be a number"));
    r.text("2222");
    r.click("Key file");
    r.check("a key file can be chosen", r.sees("Passphrase") && r.sees("Browse"));
    r.click("Save");
    r.check("a key login needs a key", r.sees("Choose the key file"));
    r.shot("form-key");
    r.click("Ask every time");
    r.click("Same as address");
    r.text("web-01");
    r.click("Save");
    r.check("names are unique", r.sees("You already have a host called web-01"));
    r.text("box");
    r.press_folders();
    r.shot("form-folders");
    let p = r.find("Testing");
    r.click_at(p);
    r.click("Keep programs running while disconnected (needs tmux on the server)");
    r.click("Save");
    let h = r.app(|a| a.book.hosts.iter().find(|h| h.name == "box").cloned()).unwrap_or_default();
    r.check("everything is saved", (&h.address[..], &h.user[..], h.port, h.tmux, h.keepalive, h.reconnect) == ("10.0.0.9", "ann", 2222, true, 30, true));
    r.check("in the chosen folder", listed(r).last().unwrap() == "box");
    r.check("Save alone does not connect", r.app(|a| a.tabs.is_empty()));
    r.right_at(host_at(r, "box"));
    r.click("Edit");
    r.check("editing shows the same form", r.sees("Edit box") && r.sees("10.0.0.9"));
    r.key(Key::Escape, NONE);
    r.check("Esc closes it", !r.sees("Edit box"));
    r.right_at(host_at(r, "box"));
    r.click("Duplicate");
    r.check("a copy gets its own name", r.sees("box copy"));
    r.click("Save");
    r.check("and is saved", listed(r).contains(&"box copy".into()));
    r.right_at(host_at(r, "Testing"));
    r.click("New host here");
    r.check("New host here fills in the folder", r.all("Testing").len() >= 2);
    r.click("Cancel");
}

fn splits(r: &mut Robot, w: &World) {
    connect(r, "web-01");
    r.key(Key::D, BOTH);
    login(r);
    let ids = |r: &Robot| r.app(|a| a.tabs[a.cur].tree.leaves());
    let two = ids(r);
    r.check("split right", two.len() == 2);
    r.drag(host_at(r, "web-02"), pos2(900.0, 700.0));
    login(r);
    let three = ids(r);
    r.check("dropping a host on a terminal opens it there", three.len() == 3 && r.sees("deploy@web-02"));
    r.shot("three");
    let head = |r: &Robot, id: u64| r.place(Id::unique(("head", id)));
    let (a, b) = (head(r, three[0]), head(r, three[1]));
    let gap = pos2((a.right() + b.left()) / 2.0, 500.0);
    r.drag(gap, gap - vec2(150.0, 0.0));
    let moved = head(r, three[0]).width();
    r.check("dividers drag", (moved - (a.width() - 150.0)).abs() < 4.0);
    r.double_at(gap - vec2(150.0, 0.0));
    r.check("double-click evens them", (head(r, three[0]).width() - head(r, three[1]).width()).abs() < 2.0);
    // Moving terminals by their bars
    let from = head(r, three[2]).left_center() + vec2(60.0, 0.0);
    r.carry(from, pos2(MIDDLE.left() + 20.0, 400.0));
    r.shot("moving");
    r.let_go();
    r.check("a terminal moves to another's edge", ids(r)[0] == three[2]);
    let now = ids(r);
    let (x, y) = (head(r, now[0]), head(r, now[1]));
    r.drag(x.left_center() + vec2(60.0, 0.0), pos2(y.center().x, y.bottom() + 300.0));
    r.check("dropping in the middle swaps", ids(r)[..2] == [now[1], now[0]]);
    // One typing for all
    r.click("Type into all");
    r.line("echo together");
    r.wait(300);
    r.shot("type-all");
    r.check("typing reaches every terminal", asked(&w.one, "echo together") == 2 && asked(&w.two, "echo together") == 1);
    r.check("and they say so", r.sees("receiving your typing"));
    r.click("Type into all");
    r.line("echo alone");
    r.wait(200);
    r.check("and stops when switched off", asked(&w.one, "echo alone") + asked(&w.two, "echo alone") == 1);
    // Tabs
    connect(r, "staging");
    r.check("a second tab", r.app(|a| (a.tabs.len(), a.cur)) == (2, 1));
    r.key(Key::Tab, CTRL);
    r.check("Ctrl+Tab goes round", r.app(|a| a.cur) == 0);
    let tab = |r: &Robot, i: usize| r.place(Id::unique(("tab", r.app(move |a| a.tabs[i].tree.leaves()[0]))));
    let (first, second) = (tab(r, 0), tab(r, 1));
    r.drag(first.center() - vec2(20.0, 0.0), second.right_center() - vec2(6.0, 0.0));
    r.check("tabs can be reordered", r.app(|a| a.tabs[1].tree.leaves().len()) == 3);
    // Coming back
    let shape = r.app(|a| a.tabs.iter().map(|t| t.tree.leaves().len()).collect::<Vec<_>>());
    r.restart();
    r.check("tabs and splits come back after a restart", r.app(|a| a.tabs.iter().map(|t| t.tree.leaves().len()).collect::<Vec<_>>()) == shape);
    r.until_sees("Password for");
    r.shot("restored");
    r.key(Key::Escape, NONE);
    r.wait(300);
    r.check("refusing a login leaves a way to try again", r.sees("Try again") || r.sees("Password for"));
}

fn terminal(r: &mut Robot, w: &World) {
    connect(r, "web-01");
    let line = r.all("Welcome to web-01").last().copied().unwrap();
    r.drag(line.left_center() + vec2(1.0, 0.0), line.right_center() - vec2(1.0, 0.0));
    r.check("selecting copies", r.clipboard() == "Welcome to web-01");
    r.shot("selection");
    r.double_at(line.left_center() + vec2(12.0, 0.0));
    r.check("a double-click takes a word", r.clipboard() == "Welcome");
    r.set_clipboard("echo pasted\n");
    r.right_at(pos2(600.0, 500.0));
    r.wait(150);
    r.check("right-click pastes, without running it", r.sees("echo pasted") && asked(&w.one, "echo pasted") == 0);
    r.key(Key::Enter, NONE);
    r.set_clipboard("echo one\r\necho two\r\n");
    r.key(Key::V, CTRL);
    r.shot("paste-warning");
    r.check("several lines ask first", r.sees("Paste 2 lines into web-01?"));
    r.click("Cancel");
    r.wait(100);
    r.check("and can be refused", asked(&w.one, "echo one") == 0);
    r.right_at(pos2(600.0, 500.0));
    r.click("Paste");
    r.wait(200);
    r.check("or let through", asked(&w.one, "echo one") == 1 && asked(&w.one, "echo two") == 1);
    r.text("abc");
    r.key(Key::Backspace, NONE);
    r.text("d");
    r.key(Key::Enter, NONE);
    r.wait(100);
    r.check("backspace works", asked(&w.one, "abd") == 1);
    r.text("zzz");
    r.key(Key::C, CTRL);
    r.wait(100);
    r.check("Ctrl+C reaches the program", r.sees("zzz^C") || r.sees("^C"));

    r.line("many");
    r.until_sees("line 200");
    r.goto(pos2(600.0, 400.0));
    r.wheel(10.0);
    r.check("the wheel scrolls back", !r.sees("line 200") && r.sees("line 150"));
    r.shot("scrolled");
    r.text("x");
    r.check("typing returns to the bottom", r.until_sees("line 200"));
    r.key(Key::Backspace, NONE);
    r.key(Key::Home, Modifiers::SHIFT);
    r.check("Shift+Home goes to the top", r.sees("Welcome to web-01"));
    r.key(Key::End, Modifiers::SHIFT);
    r.key(Key::F, BOTH);
    r.text("line 5");
    r.shot("find");
    r.check("find counts what it sees", r.sees("11 of 11"));
    r.key(Key::Enter, NONE);
    r.check("Enter goes to the one before", r.sees("10 of 11"));
    r.key(Key::Escape, NONE);
    r.check("Esc closes it", !r.sees("10 of 11"));
    r.line("echo back");
    r.wait(150);
    r.check("and typing goes to the terminal again", asked(&w.one, "echo back") == 1);

    let before = w.one.size.lock().0;
    r.key(Key::Plus, CTRL);
    r.key(Key::Plus, CTRL);
    r.line("clear");
    r.line("boxes");
    r.wait(250);
    r.check("bigger text means fewer columns", w.one.size.lock().0 < before);
    r.shot("big");
    r.key(Key::Num0, CTRL);
    r.wait(250);
    r.check("Ctrl+0 puts it back", w.one.size.lock().0 == before);
    r.shot("boxes");
}

/// Makes the pictures in the readme. The servers and everything on them are made up.
fn tour(r: &mut Robot, w: &World) {
    let bar = |name: &str, full: usize, color: u8| format!("  {name:<5}\x1b[3{color}m{}\x1b[90m{}\x1b[0m {:>3}%\n", "█".repeat(full), "░".repeat(20 - full), full * 5);
    let status = format!(
        "\n{}{}{}\n  \x1b[1mPID   USER       CPU  COMMAND\x1b[0m\n  812   www-data   21%  \x1b[36mnginx\x1b[0m: worker\n  1204  deploy     14%  \x1b[36mnode\x1b[0m server.js\n  977   redis       3%  \x1b[36mredis-server\x1b[0m\n  1     root        0%  \x1b[36msystemd\x1b[0m\n\n",
        bar("cpu", 7, 2), bar("mem", 13, 3), bar("disk", 6, 4)
    );
    let log = [("12", "GET", "/", 2, 200), ("12", "GET", "/cart", 2, 200), ("13", "POST", "/login", 2, 302), ("14", "GET", "/teapot", 3, 418), ("15", "GET", "/old-page", 1, 404), ("16", "GET", "/checkout", 2, 200), ("17", "POST", "/pay", 2, 201)]
        .map(|(s, m, p, c, n)| format!("\x1b[90m09:21:{s}\x1b[0m {m:<4} {p:<11}\x1b[3{c}m{n}\x1b[0m\n"))
        .concat();
    let table = "  shop     | orders | today\n ----------+--------+-------\n  Lisbon   |  4,812 |   \x1b[32m+38\x1b[0m\n  Toronto  |  3,960 |   \x1b[32m+21\x1b[0m\n  Nairobi  |  2,745 |   \x1b[32m+44\x1b[0m\n(3 rows)\n\n".to_owned();
    for s in [&w.one, &w.two].into_iter().chain(&w.three) {
        s.canned.lock().extend([("status".to_owned(), status.clone()), ("tail access.log".to_owned(), log.clone()), ("./orders.sh".to_owned(), table.clone())]);
        s.canned.lock().insert("uptime".into(), " 09:21:40 up 41 days\n load average: 0.18, 0.22, 0.20\n".into());
    }
    w.one.put("var/www/shop/backup.tar.gz", &vec![7; 9 << 20]);
    let mut n = 0;
    let mut frame = |r: &Robot| {
        n += 1;
        r.shot(&format!("frame-{n:02}"));
    };
    connect(r, "web-01");
    r.line("cd /var/www/shop");
    r.until_sees("nginx.conf");
    frame(r);
    r.line("status");
    r.wait(300);
    frame(r);
    r.carry(host_at(r, "web-02"), pos2(1015.0, 420.0));
    frame(r);
    r.let_go();
    login(r);
    r.line("tail access.log");
    r.wait(300);
    frame(r);
    r.carry(host_at(r, "db-primary"), pos2(830.0, 755.0));
    frame(r);
    r.let_go();
    login(r);
    r.line("./orders.sh");
    r.wait(300);
    r.click_at(pos2(420.0, 700.0));
    r.until_sees("nginx.conf");
    r.wait(6500); // Let passing messages go.
    frame(r);
    r.shot("splits");
    r.click("Type into all");
    r.line("uptime");
    r.wait(300);
    frame(r);
    r.shot("type-into-all");
    r.click("Type into all");

    // The AI helper.
    let (port, _) = pretend_ai();
    r.click("Ask AI");
    r.click("OpenAI or compatible");
    r.click("https://api.openai.com/v1");
    r.key(Key::A, CTRL);
    r.text(&format!("http://127.0.0.1:{port}/v1"));
    r.click("The model's name, from your provider");
    r.text("tiny");
    r.click("Test and connect");
    r.until("connected", |r| !r.sees("Connect an AI"));
    r.line("remove old logs");
    r.until_sees("This permanently deletes files.");
    r.shot("ai-helper");
    r.key(Key::Escape, NONE);

    // Copying from one server to another.
    let first = lists(r)[0].0;
    r.press(pin(first));
    connect(r, "web-02");
    open_folder(r, "/var/www");
    let ids = lists(r);
    let place = |r: &Robot, id: u64| r.place(Id::unique(("files", id)));
    let (top, low) = (place(r, ids[0].0), place(r, ids[1].0));
    r.carry(r.within("nginx.conf", top), low.center_bottom() - vec2(0.0, 40.0));
    r.let_go();
    r.until("copied", |_| w.two.get("/var/www/nginx.conf").is_some());
    w.two.slow.store(60, SeqCst);
    let top = place(r, ids[0].0);
    r.carry(r.within("backup.tar.gz", top), place(r, ids[1].0).center_bottom() - vec2(0.0, 40.0));
    frame(r);
    r.shot("drag-between-servers");
    r.let_go();
    r.wait(1500);
    r.shot("copying");
    r.check("the tour was made", true);
}

/// What a hostile server, file or clipboard might try.
fn attacks(r: &mut Robot, w: &World) {
    // A server that takes the key and then asks for a password must not get the key's passphrase.
    r.click_at(host_at(r, "keyed"));
    r.until_sees("Trust and connect");
    r.click("Trust and connect");
    r.until_sees("Passphrase for your key");
    r.line("my key phrase");
    r.until_sees("Choose a master password");
    r.line("open sesame");
    r.line("open sesame");
    r.check("a passphrase can be saved", r.until("saved", |r| r.app(|a| a.book.hosts.iter().any(|h| h.name == "keyed" && h.has_secret))));
    w.one.greedy.store(true, SeqCst);
    r.click_at(host_at(r, "keyed"));
    r.check("asked for a password as well, the app asks the user", r.until_sees("Password for"));
    r.check("and the server never saw the passphrase", !w.one.tried.lock().iter().any(|t| t.contains("phrase")));
    r.key(Key::Escape, NONE);
    r.wait(300);
    w.one.greedy.store(false, SeqCst);

    // The clipboard.
    let clip = |t: &str, b64: &str| (t.to_owned(), format!("\x1b]52;c;{b64}\x07"));
    w.one.canned.lock().extend([clip("clip", "ZnJvbS1zZXJ2ZXI="), ("full".into(), "\x1b[?1049h".into())]);
    connect(r, "web-01");
    let first = r.app(|a| a.live().unwrap());
    r.line("clip");
    r.check("the terminal in use may copy, and says so", r.until("copied", |r| r.clipboard() == "from-server") && r.until_sees("web-01 put text on your clipboard"));
    connect(r, "web-02");
    r.set_clipboard("mine");
    r.app(move |a| a.panes[&first].link().unwrap().send(b"clip\r".to_vec()));
    r.until("it ran", |_| asked(&w.one, "clip") == 2);
    r.wait(300);
    r.check("one in the background can't swap the clipboard", r.clipboard() == "mine");
    let n = w.two.commands.lock().len();
    r.set_clipboard("id\rwhoami\r");
    r.key(Key::V, CTRL);
    r.check("hidden Enter keys in a paste are noticed", r.sees("Paste 2 lines into web-02?"));
    r.click("Cancel");
    r.set_clipboard("echo a\u{3}b\u{15}c");
    r.key(Key::V, CTRL);
    r.key(Key::Enter, NONE);
    r.wait(200);
    r.check("control keys in a paste are left out", asked(&w.two, "echo abc") == 1 && w.two.commands.lock().len() == n + 1);
    w.two.canned.lock().insert("full".into(), "\x1b[?1049h".into());
    r.line("full");
    r.wait(200);
    r.set_clipboard("one\ntwo");
    r.right_at(pos2(600.0, 500.0));
    r.check("full-screen programs such as tmux still get the warning", r.sees("Paste 2 lines into web-02?"));
    r.click("Cancel");

    // Text shown in a local terminal claims the shell is on another computer.
    let bait = r.app(|a| a.data_folder()).join("bait.txt");
    std::fs::write(&bait, "\x1b]9;9;\\\\127.0.0.1\\bait\x07\x1b]7;file:///UNC/127.0.0.1/bait\x07seen").unwrap();
    r.click_at(host_at(r, "Command Prompt"));
    r.until("a prompt", |r| r.texts().iter().any(|t| t.contains(":\\") && t.contains('>')));
    r.line(&format!("type \"{}\" & ping -n 3 127.0.0.1 > nul", bait.display()));
    r.until_sees("seen");
    r.wait(800);
    let at = r.app(|a| a.live().map_or((None, None), |p| (a.folder_of(p), a.panes[&p].term.lock().announced.clone())));
    r.check("the bait was really taken in", at.1.as_deref().is_some_and(|d| d.contains("UNC")));
    r.check("a folder on another computer is not followed", !at.0.unwrap_or_default().contains("UNC"));
    r.shot("bait");
}

fn local(r: &mut Robot, _: &World) {
    r.until("the shells of this PC", |r| r.sees_within("PowerShell", HOSTS));
    r.click_at(host_at(r, "PowerShell"));
    r.check("PowerShell starts", r.until("PS", |r| r.texts().iter().any(|t| t.contains("PS C:") || t.contains("PS F:"))));
    r.line("echo ('hi-' + 'there')");
    r.check("and runs things", r.until_sees("hi-there"));
    r.line("cd C:\\Windows");
    r.check("the file list follows it", r.until("Windows", |r| r.sees_within("appcompat", FILES)));
    r.shot("powershell");
    r.line("exit");
    r.check("exit closes the tab", r.until("no tabs", |r| r.app(|a| a.tabs.is_empty())));
    r.click_at(host_at(r, "Command Prompt"));
    r.until("a prompt", |r| r.texts().iter().any(|t| t.contains(":\\") && t.contains('>')));
    r.line("cd /d C:\\Windows\\System32");
    r.check("Command Prompt is followed too", r.until("System32", |r| lists(r)[0].1.eq_ignore_ascii_case("/C:/Windows/System32")));
    let id = lists(r)[0].0;
    r.press(tool(id, "Up one folder"));
    r.check("up works on this PC", r.until("up", |r| lists(r)[0].1.eq_ignore_ascii_case("/C:/Windows")));
    r.press(tool(id, "Up one folder"));
    r.press(tool(id, "Up one folder"));
    r.check("the drives are at the top", r.until("drives", |r| lists(r)[0].1 == "/" && r.sees_within("C:", FILES)));
    r.shot("drives");
}

fn files(r: &mut Robot, w: &World) {
    for i in 0..400 {
        w.one.put(&format!("srv/many/file-{i:03}.log"), b"x");
    }
    connect(r, "web-01");
    open_folder(r, "/var/www/shop");
    let id = lists(r)[0].0;
    let at = |r: &Robot| lists(r)[0].1.clone();
    r.double_at(file_at(r, "releases"));
    r.check("double-click opens a folder", r.until("releases", |r| at(r) == "/var/www/shop/releases"));
    r.press(tool(id, "Back"));
    r.check("back", r.until("back", |r| at(r) == "/var/www/shop"));
    r.press(tool(id, "Forward"));
    r.check("forward", r.until("forward", |r| at(r) == "/var/www/shop/releases"));
    r.press(tool(id, "Up one folder"));
    r.until("up", |r| at(r) == "/var/www/shop");
    r.check("going up selects where you were", r.until("chosen", |r| r.sees("releases")));
    r.click_at(file_at(r, "var"));
    r.check("the path is clickable", r.until("var", |r| at(r) == "/var"));
    r.press(tool(id, "Home folder"));
    r.check("home", r.until("home", |r| at(r) == "/home/deploy"));
    r.click_at(pos2(1300.0, 97.0));
    r.shot("typing-path");
    r.line("/srv/many");
    r.check("a path can be typed", r.until("many", |r| at(r) == "/srv/many" && r.sees("follows terminal, 400 items")));
    r.key(Key::End, NONE);
    r.check("End goes to the last file", r.sees("file-399.log"));
    r.shot("many");
    r.text("f");
    r.check("letters jump", r.sees("file-000.log"));
    r.goto(pos2(1200.0, 400.0));
    r.wheel(-20.0);
    r.wait(400);
    r.check("the wheel scrolls", !r.sees("file-000.log"));
    r.click("Filter");
    r.text("39");
    r.check("the filter narrows it", r.sees("14 items") || r.sees("follows terminal, 14 items"));
    r.key(Key::Escape, NONE);
    r.check("Esc clears it", r.sees("follows terminal, 400 items"));

    open_folder(r, "/var/www/shop/shared");
    open_folder(r, "/var/www/shop");
    r.press(pin(id));
    r.click_at(pos2(600.0, 700.0));
    r.line("cd /srv");
    r.wait(400);
    r.check("a pinned list stays put", lists(r) == [(id, "/var/www/shop".into(), "web-01".into())]);
    r.right_at(pos2(1200.0, 600.0));
    r.shot("list-menu");
    r.click("New folder");
    r.shot("naming");
    r.line("made here");
    r.check("new folder", r.until("folder", |r| r.sees_within("made here", FILES)) && w.one.real("/var/www/shop/made here").is_dir());
    r.right_at(pos2(1200.0, 600.0));
    r.click("New file");
    r.text("notes");
    r.key(Key::Enter, NONE);
    r.check("new file keeps its ending", r.until("file", |r| r.sees_within("notes.txt", FILES)));
    r.key(Key::F2, NONE);
    r.text("todo");
    r.key(Key::Enter, NONE);
    r.check("F2 renames", r.until("renamed", |r| r.sees_within("todo.txt", FILES)) && w.one.get("/var/www/shop/todo.txt").is_some());
    r.key(Key::Delete, NONE);
    r.check("deleting asks", r.sees("Delete todo.txt?"));
    r.shot("delete-file");
    r.click("Delete");
    r.check("and deletes", r.until("gone", |r| !r.sees_within("todo.txt", FILES)) && w.one.get("/var/www/shop/todo.txt").is_none());
    r.right_at(file_at(r, "photos"));
    r.shot("folder-menu");
    r.click("Copy path");
    r.check("copy path", r.clipboard() == "/var/www/shop/photos");
    r.right_at(pos2(1200.0, 650.0));
    r.click("Show hidden files");
    r.check("hidden files can be hidden", !r.sees_within(".env", FILES));
    r.right_at(file_at(r, "photos"));
    r.click("Open terminal here");
    login(r);
    r.check("a terminal opens in that folder", r.until("there", |r| r.sees("/var/www/shop/photos")));
}

fn copies(r: &mut Robot, w: &World) {
    connect(r, "web-01");
    open_folder(r, "/var/www/shop");
    let one = lists(r)[0].0;
    r.press(pin(one));
    connect(r, "web-02");
    open_folder(r, "/var/www");
    let ids = lists(r);
    r.check("pinned list above, the other follows", ids.len() == 2 && ids[0].2 == "web-01" && ids[1].2 == "web-02");
    let place = |r: &Robot, id: u64| r.place(Id::unique(("files", id)));
    let two = ids[1].0;
    // The rows of each list; they move when copies appear below them.
    let top = |r: &Robot| place(r, one);
    let low = |r: &Robot| place(r, two);
    let free = |r: &Robot| low(r).center_bottom() - vec2(0.0, 12.0);
    r.carry(r.within("nginx.conf", top(r)), free(r));
    r.shot("drag-between");
    r.let_go();
    r.check("dragging copies between servers", r.until("copied", |_| w.two.get("/var/www/nginx.conf").is_some()));
    r.check("the list shows it by itself", r.until("shown", |r| r.sees_within("nginx.conf", low(r))));
    w.two.put("var/www/nginx.conf", b"theirs");
    r.drag(r.within("nginx.conf", top(r)), free(r));
    r.until_sees("nginx.conf is already there");
    r.shot("clash");
    r.click("Skip");
    r.wait(300);
    r.check("skip leaves it", w.two.get("/var/www/nginx.conf").unwrap() == b"theirs");
    r.carry(r.within("nginx.conf", top(r)), free(r));
    r.shot("again");
    r.let_go();
    r.until_sees("nginx.conf is already there");
    r.click("Keep both");
    r.check("keep both makes a second one", r.until("second", |_| w.two.get("/var/www/nginx (2).conf").is_some()));
    // A whole folder, onto a folder's own row
    r.drag(r.within("photos", top(r)), r.within("shop", low(r)));
    r.check("a folder dropped on a folder goes inside", r.until("folder", |_| w.two.get("/var/www/shop/photos/b.jpg").is_some_and(|b| b.len() == 9000)));
    // Keyboard, several files
    r.click("Clear");
    r.check("finished copies can be cleared", r.sees("No copies running") && !r.sees("Done"));
    r.click_at(r.within("deploy.sh", top(r)));
    r.hold(CTRL);
    r.click_at(r.within("nginx.conf", top(r)));
    r.hold(NONE);
    r.key(Key::C, CTRL);
    r.click_at(free(r));
    r.key(Key::V, CTRL);
    r.until_sees("nginx.conf is already there");
    r.click("Replace");
    r.check("Ctrl+C and Ctrl+V copy several", r.until("both", |_| w.two.get("/var/www/deploy.sh").is_some() && w.two.get("/var/www/nginx.conf").is_some_and(|b| b != b"theirs")));
    // From and to this PC
    let dir = std::env::temp_dir().join(format!("portside-pc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("from-pc.txt"), "hello").unwrap();
    r.set_clipboard_files(vec![dir.join("from-pc.txt")]);
    r.click_at(free(r));
    r.key(Key::V, CTRL);
    r.check("files copied in Explorer can be pasted", r.until("from pc", |_| w.two.get("/var/www/from-pc.txt").is_some_and(|b| b == b"hello")));
    r.shot("done");
    // A slow, big one can be cancelled
    r.click("Clear");
    w.one.put("var/www/shop/big.iso", &vec![7; 6_000_000]);
    w.two.slow.store(60, SeqCst);
    r.press(tool(one, "Refresh"));
    r.until("big", |r| r.sees_within("big.iso", top(r)));
    r.drag(r.within("big.iso", place(r, one)), free(r));
    r.until("progress", |r| r.sees("/s, "));
    r.shot("progress");
    let job = r.app(|a| a.last_job());
    r.press(Id::unique(("job", job)).with("Cancel"));
    r.check("a copy can be cancelled", r.until_sees("Cancelled") && w.two.get("/var/www/big.iso").is_none());
    w.two.slow.store(0, SeqCst);
    // Side by side when wide
    r.drag(pos2(MIDDLE.right() + 4.0, 500.0), pos2(700.0, 500.0));
    let (a, b) = (place(r, one), place(r, two));
    r.check("a wide panel puts lists side by side", (a.top() - b.top()).abs() < 1.0 && a.right() < b.left());
    r.shot("wide");
    let gap = pos2((a.right() + b.left()) / 2.0, 400.0);
    r.drag(gap, gap + vec2(80.0, 0.0));
    r.check("their divider drags", place(r, one).width() > a.width() + 60.0);
    r.double_at(gap + vec2(80.0, 0.0));
    r.check("and evens out", (place(r, one).width() - place(r, two).width()).abs() < 2.0);
    let _ = std::fs::remove_dir_all(dir);
}

fn dropped(r: &mut Robot, w: &World) {
    let p = host_at(r, "web-02");
    r.click_at(p);
    r.until_sees("Trust and connect");
    r.click("Trust and connect");
    r.until_sees("Password for");
    r.line("wrong");
    r.check("a wrong password asks again", r.until_sees("not accepted"));
    r.shot("wrong-password");
    r.text("secret");
    r.click("Remember it, encrypted on this PC");
    r.key(Key::Enter, NONE);
    r.check("Enter logs in", r.until_sees("deploy@web-02"));
    w.two.away.store(true, SeqCst);
    w.two.drop_all();
    r.check("a lost connection says so", r.until_sees("Reconnecting in"));
    r.shot("lost");
    w.two.away.store(false, SeqCst);
    r.click("Reconnect now");
    r.check("and comes back without asking for the password", r.until("back", |r| !r.sees("Reconnecting in") && w.two.logins.load(SeqCst) == 2 && !r.sees("Password for")));
    r.line("echo again");
    r.wait(200);
    r.check("typing works again", asked(&w.two, "echo again") == 1);
    r.line("exit");
    r.check("exit ends the session", r.until_sees("Connect again"));
    r.shot("ended");
    r.key(Key::Enter, NONE);
    r.check("Enter connects again", r.until("again", |r| w.two.logins.load(SeqCst) == 3 || r.sees("Password for")));
    if r.sees("Password for") {
        login(r);
    }
    r.wait(200);
    // A different machine at the same address
    let real = w.two.identity.swap(9, SeqCst);
    r.key(Key::W, BOTH);
    r.check("Ctrl+Shift+W closes", r.app(|a| a.tabs.is_empty()));
    let p = host_at(r, "web-02");
    r.click_at(p);
    r.check("a changed identity is a warning", r.until_sees("The identity of web-02 has changed"));
    r.shot("changed-key");
    r.key(Key::Enter, NONE);
    r.wait(300);
    r.check("and refusing is the default", !r.sees("Password for") && r.sees("Try again"));
    r.shot("refused");
    // Codes
    w.two.identity.store(real, SeqCst);
    let p = host_at(r, "build-runner");
    r.click_at(p);
    r.until("a question", |r| r.sees("Trust the new identity") || r.sees("Trust and connect") || r.sees("Password for"));
    r.until_sees("Password");
    r.line("secret");
    r.check("a code is asked for", r.until_sees("Verification code"));
    r.shot("code");
    r.line("123456");
    r.check("and accepted", r.until_sees("twofa@web-02"));
}

fn vault(r: &mut Robot, w: &World) {
    let p = host_at(r, "web-01");
    r.click_at(p);
    r.until_sees("Trust and connect");
    r.click("Trust and connect");
    r.until_sees("Password for");
    r.line("secret");
    r.check("the first saved password asks for a master password", r.until_sees("Choose a master password"));
    r.shot("create");
    r.line("open sesame");
    r.line("open sesam");
    r.check("both have to match", r.sees("The two are not the same."));
    r.line("open sesame");
    r.check("then it is made", r.until("made", |r| !r.sees("Choose a master password")) && r.app(|a| a.book.hosts[0].has_secret));
    let n = w.one.logins.load(SeqCst);
    let p = host_at(r, "web-01");
    r.click_at(p);
    r.check("the next login needs no typing", r.until("in", |_| w.one.logins.load(SeqCst) == n + 1));
    r.restart();
    r.check("after a restart it asks for the master password once", r.until_sees("Unlock your saved passwords"));
    r.shot("unlock");
    r.line("wrong one");
    r.wait(600);
    r.shot("unlock-wrong");
    r.check("a wrong one is refused", r.sees("Unlock your saved passwords"));
    r.line("open sesame");
    r.check("the right one connects every tab", r.until("both", |_| w.one.logins.load(SeqCst) == n + 3));
    let dir = r.app(|a| a.data_folder());
    let text: String = std::fs::read_dir(&dir).unwrap().flatten().map(|f| String::from_utf8_lossy(&std::fs::read(f.path()).unwrap_or_default()).into_owned()).collect();
    r.check("no password is readable on disk", !text.contains("\"secret\"") && !text.contains("open sesame"));
}

fn edits(r: &mut Robot, w: &World) {
    connect(r, "web-01");
    open_folder(r, "/var/www/shop");
    r.double_at(file_at(r, "deploy.sh"));
    r.until_sees("Open in your editor. Saving uploads it.");
    let local = r.app(|a| a.edited()).pop().unwrap_or_default();
    r.check("a file opens in the editor", std::fs::read(&local).is_ok_and(|b| b.starts_with(b"deploy.sh")));
    r.shot("editing");
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(&local, "new text").unwrap();
    r.check("saving uploads it", r.until("upload", |_| w.one.get("/var/www/shop/deploy.sh").is_some_and(|b| b == b"new text")));
    r.check("and says so", r.until_sees("Saved and uploaded just now"));
    std::thread::sleep(Duration::from_millis(1100));
    w.one.put("var/www/shop/deploy.sh", b"someone else was here");
    std::fs::write(&local, "my second").unwrap();
    r.check("a change on both sides asks", r.until_sees("deploy.sh changed on the server"));
    r.shot("clash");
    r.check("nothing is overwritten until then", w.one.get("/var/www/shop/deploy.sh").unwrap().starts_with(b"someone"));
    r.click("Upload mine");
    r.check("mine can win", r.until("mine", |_| w.one.get("/var/www/shop/deploy.sh").is_some_and(|b| b == b"my second")));
    r.press(Id::unique(("edit", &local)));
    r.check("it can be ended", r.until("ended", |r| r.app(|a| a.edited().is_empty())));
}

/// A pretend AI service. Gives its port, and the last thing it was asked.
fn pretend_ai() -> (u16, std::sync::Arc<std::sync::Mutex<String>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut got = String::new();
            let mut buf = [0; 8192];
            while !got.contains("Request: ") || !got.trim_end().ends_with('}') {
                match s.read(&mut buf) {
                    Ok(n) if n > 0 => got += &String::from_utf8_lossy(&buf[..n]),
                    _ => break,
                }
            }
            let answer = if got.contains("old logs") {
                r#"{\"command\":\"find . -name '*.log' -mtime +30 -delete\",\"note\":\"Removes logs older than 30 days.\"}"#
            } else {
                r#"{\"command\":\"du -sh * | sort -h\",\"note\":\"Shows the size of everything here, biggest last.\"}"#
            };
            *log.lock().unwrap() = got;
            let body = format!(r#"{{"choices":[{{"message":{{"content":"{answer}"}}}}]}}"#);
            let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    (port, seen)
}

fn helper(r: &mut Robot, w: &World) {
    let (port, seen) = pretend_ai();
    connect(r, "web-01");
    open_folder(r, "/var/www/shop");
    r.click("Ask AI");
    r.shot("setup");
    r.check("it starts with setting up", r.sees("Connect an AI"));
    r.click("Test and connect");
    r.check("a key is needed", r.sees("Enter your API key."));
    r.click("OpenAI or compatible");
    r.shot("setup-other");
    r.click("https://api.openai.com/v1");
    r.key(Key::A, CTRL);
    r.text(&format!("http://127.0.0.1:{port}/v1"));
    r.click("The model's name, from your provider");
    r.text("tiny");
    r.click("Test and connect");
    r.check("it tests the connection first", r.until("connected", |r| !r.sees("Connect an AI")) && r.sees("What do you want to do?"));
    r.line("what takes the most space");
    r.check("it suggests a command", r.until_sees("du -sh * | sort -h"));
    r.shot("answer");
    let sent = seen.lock().unwrap().clone();
    r.check("it is told the system and folder, not the screen", sent.contains("Debian") && sent.contains("/var/www/shop") && !sent.contains("Welcome to") && !sent.contains("secret"));
    r.click("Put at prompt");
    r.wait(200);
    r.check("the command waits at the prompt", asked(&w.one, "du -sh * | sort -h") == 0 && r.texts().iter().any(|t| t.trim().ends_with("sort -h")));
    r.key(Key::Enter, NONE);
    r.wait(200);
    r.check("Enter runs it", asked(&w.one, "du -sh * | sort -h") == 1);
    r.press(Id::unique("ask ai"));
    r.key(Key::A, CTRL);
    r.line("remove old logs");
    r.check("dangerous commands carry a warning", r.until_sees("This permanently deletes files."));
    r.shot("danger");
    r.key(Key::Escape, NONE);
    r.check("Esc closes it", !r.sees("Put at prompt"));
}

fn small(r: &mut Robot, w: &World) {
    connect(r, "web-01");
    open_folder(r, "/var/www/shop");
    r.resize(720.0, 460.0);
    r.shot("smallest");
    r.click("New host");
    r.wait(200);
    r.shot("smallest-form");
    r.goto(pos2(360.0, 230.0));
    r.wheel(-20.0);
    r.wait(400);
    r.shot("smallest-form-end");
    r.check("the form scrolls when it can't fit", r.sees("Save and connect"));
    r.key(Key::Escape, NONE);
    r.press(Id::unique("side l"));
    r.press(Id::unique("side r"));
    r.shot("sides-hidden");
    r.check("both sides can be hidden", !r.sees("New folder") && !r.sees("nginx.conf"));
    r.resize(1360.0, 800.0);
    r.press(Id::unique("side l"));
    r.press(Id::unique("side r"));
    r.check("and shown again", r.sees("New folder") && r.sees("nginx.conf"));
    r.drag(pos2(231.0, 400.0), pos2(20.0, 400.0));
    r.check("dragging an edge shut hides it", !r.sees("New folder"));
    r.press(Id::unique("side l"));
    r.drag(pos2(231.0, 400.0), pos2(330.0, 400.0));
    r.wait(200);
    r.shot("wider-left");
    let _ = &w.two;
}
