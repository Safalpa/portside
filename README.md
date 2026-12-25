<div align="center">

<img src="docs/pictures/icon.png" width="84" alt="">

# Portside

**All your servers in one small window.**<br>
An SSH client for Windows with split terminals and your files right beside them.

### [⬇ Download for Windows](https://github.com/Safalpa/portside/raw/main/download/Portside-0.1.1-windows-x64.zip)

Free for everyone. One 12 MB exe, nothing to install.

<img src="docs/pictures/tour.gif" width="900" alt="Opening servers and dragging them side by side in Portside">

</div>

## Up and running in a minute

1. **[Download the zip](https://github.com/Safalpa/portside/raw/main/download/Portside-0.1.1-windows-x64.zip)** and unzip it anywhere you can save files. A USB stick works too.
2. Open `Portside.exe`. Windows may say it doesn't know the publisher, because the app isn't signed. If you're happy to go on, choose **More info**, then **Run anyway**.
3. Click **New host**, or type `user@host` in the search box and press Enter.

To remove it, delete the folder. It leaves nothing in the registry.

## What it does

### 🪟 Split it your way

Drag a server from the list to the edge of a terminal and it opens right there. Drag the dividers, move terminals around, and find your tabs where you left them next time.

### 📣 Type once, run everywhere

Turn on **Type into all** and every terminal in the tab gets what you type. The bars light up so you always know who is listening.

<img src="docs/pictures/type-into-all.png" width="900" alt="One command running in three terminals at once">

### 📁 Files that follow you

`cd` somewhere and the file list goes with you. Pin a list to keep it in view, then drag files straight from one server to another. If the connection drops, the copy picks up where it stopped.

<img src="docs/pictures/copying.png" width="900" alt="Copying a file from one server to another">

Double-click a remote file to open it in your own editor. Every save uploads it.

### 🤖 Forgot the command? Ask

Say what you want in plain words and get a command back. It never runs anything for you, and it warns you about the scary ones. It's optional, and works with Claude, OpenAI-compatible services, or Ollama on your own PC.

<img src="docs/pictures/ai-helper.png" width="900" alt="The AI helper warning that a command deletes files">

### And the everyday things

- Folders, colours, tags and search for your servers
- Copy by selecting, paste with a right-click, and a warning before several lines run at once
- Reconnects by itself, and can keep programs running with tmux
- PowerShell, Command Prompt and WSL tabs next to your servers
- Dark, light on memory, and idle when you are

## 🔒 Looking after your passwords

Saved passwords are encrypted with a master password that only you know. If you forget it, nobody can get them back. If a server's identity suddenly changes, Portside stops and tells you:

<img src="docs/pictures/identity-changed.png" width="900" alt="A warning that a server's identity has changed">

There is no tracking. Portside talks to your servers and, if you turn it on, the AI you choose. **Share the exe with friends, never your `data` folder.**

Portside is young. It has been reviewed for security with the help of an AI, but not by an independent expert. [What was checked, and what to know](SECURITY.md).

## ⌨ Handy keys

| Keys | What they do |
| --- | --- |
| Ctrl+Shift+H | Find a server, or type `user@host` |
| Ctrl+Shift+D, Ctrl+Shift+E | Split right, split down |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous tab |
| Ctrl+Shift+T | New PowerShell tab |
| Ctrl+Shift+W | Close this terminal |
| Ctrl+Shift+F | Find in the terminal |
| Ctrl+Shift+I | Ask AI |
| Ctrl+V, right-click | Paste |
| Ctrl+plus, Ctrl+minus, Ctrl+0 | Text size |
| F2, Del | Rename, delete a host, folder or file |

## What it can't do yet

- Drag files out to Explorer. Dragging in works; for the way out, use Download, or copy and paste.
- Follow your folder on servers without `/proc`. Linux servers have it.
- Port forwarding, jump hosts, RDP, VNC or X11.

<details>
<summary><b>Where your data is kept</b></summary>

<br>

Everything is in the `data` folder beside the exe:

| File | Holds |
| --- | --- |
| `portside.json` | Hosts, folders and settings. No passwords. |
| `known_hosts.json` | The identity of each server you trusted |
| `session.json` | Open tabs and splits |
| `vault.json` | Saved passwords, encrypted |

One exception: a remote file you open for editing is kept in the Windows temp folder, under `portside-edit`, while you work on it.

</details>

<details>
<summary><b>Build it yourself</b></summary>

<br>

You need [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

    cargo build --release

The result is `target/release/portside.exe`.

    cargo test --lib

This includes real SSH sessions against a small server that runs inside the tests.

`examples/drive.rs` uses the real window like a person would and checks what happens. Give it a folder for pictures and a part: look, hosts, form, splits, terminal, local, files, copies, dropped, vault, edits, helper, small or attacks. The part called tour makes the pictures on this page, with made-up servers.

    cargo run --example drive --features drive -- pictures splits

Built with [egui](https://github.com/emilk/egui), [russh](https://github.com/Eugeny/russh) and [alacritty_terminal](https://github.com/alacritty/alacritty).

</details>

## License

[MIT](LICENSE). Use it, change it, share it.
