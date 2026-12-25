# Portside

A portable SSH client for Windows, written in Rust. One exe; everything it saves goes in the
`data` folder beside it.

- Saved hosts in folders, with colours, tags and search
- Tabs that split freely; drag terminals, hosts and dividers
- Files beside the terminal, following its folder; copy between servers and this PC, with resume
- Edit a remote file in your own editor; each save uploads
- Type into several servers at once
- Reconnects by itself, and can keep sessions alive with tmux
- Passwords encrypted with a master password; a warning when a server's identity key changes
- PowerShell, Command Prompt and WSL tabs
- Optional AI helper (Claude, OpenAI-compatible or Ollama) that suggests commands and never runs them

This is a first version. It is tested against a small SSH server inside the tests, and has not had
a security review.

## Known limits

- Files can be dragged in from Explorer, but not out to it. Use Download, or copy and paste.
- The file list follows the terminal's folder only on servers with `/proc`, such as Linux.
- No port forwarding, jump hosts, RDP, VNC or X server.

## Build

    cargo build --release

The result is `target/release/portside.exe`. Copy it to any folder you can write to.

## Test

    cargo test --lib

This includes real SSH sessions against a small server that runs inside the tests.

`examples/drive.rs` uses the real window like a person would and checks what happens. Give it a
folder for pictures and a part: look, hosts, form, splits, terminal, local, files, copies, dropped,
vault, edits, helper or small.

    cargo run --example drive --features drive -- pictures splits

## Files in `data`

| File | Holds |
| --- | --- |
| `portside.json` | Hosts, folders and settings. No passwords. |
| `known_hosts.json` | The identity key of each server you trusted |
| `session.json` | Open tabs and splits |
| `vault.json` | Saved passwords, encrypted with your master password |

One exception: a remote file you open for editing is kept in the Windows temp folder, under
`portside-edit`, while you work on it.

## Keyboard

| Keys | What they do |
| --- | --- |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous tab |
| Ctrl+Shift+D, Ctrl+Shift+E | Split right, split down |
| Ctrl+Shift+W | Close this terminal |
| Ctrl+Shift+T | New PowerShell tab |
| Ctrl+Shift+H | Search hosts, or type `user@host` to connect |
| Ctrl+Shift+F | Find in the terminal |
| Ctrl+Shift+I | Ask AI |
| Ctrl+V, right-click | Paste |
| Ctrl+plus, Ctrl+minus, Ctrl+0 | Text size |
| F2, Del | Rename, delete a host, folder or file |

## License

MIT. Free for anyone to use, change and share. See [LICENSE](LICENSE).
