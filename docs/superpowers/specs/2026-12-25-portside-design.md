# Portside (working name): design

A portable, lightweight SSH client for Windows, written in pure Rust. The look and
behaviour were settled in a clickable demo before the app was built.

## Why

A daily SSH tool with MobaXterm's convenience (saved sessions, files beside the
terminal) without its weight or clutter. Success: open it, click a server, work in
several terminals at once and move files between servers in one window.

## Decided with the user

- **Pure Rust, drawn natively.** No web view.
- **Portable:** one folder, settings beside the `.exe`, nothing in the registry.
- **Layout:** hosts on the left, files on the right, terminals between. Both sides
  collapse and resize. Dark only.
- **Tabs with free splitting:** split right or down without limit, drag dividers,
  double-click to even out, drag a terminal to another's edge to move it or to its
  middle to swap, drag a host onto a terminal to open it beside.
- **Terminal:** copy on select, right-click paste, search in scrollback, local
  PowerShell, CMD and WSL tabs, type into all terminals of a tab.
- **Hosts:** folders, colours, tags, search, quick connect (`user@host:port`).
  Drag to move or reorder, rename, delete (with undo), multi-select. Deleting a folder
  offers to keep its hosts. Deleting never closes open terminals.
- **Files:** the list follows the terminal clicked last and its current folder. Every
  list can be pinned; pinned lists stay. Lists stack, or sit side by side when the panel
  is wide, with an adjustable divider. Back, forward, up, home, refresh, clickable and
  typeable path, filter, sort, hidden files, new, rename, delete, open terminal here.
  The scrollbar floats over the list and takes no space.
- **Copying:** drag, or Ctrl+C and Ctrl+V, between lists, servers and Explorer. Queue
  with progress, cancel and resume. Asks to replace, skip or keep both.
- **Edit** a remote file in the user's own editor; each save uploads.
- **Staying connected:** keepalive (30 s default), auto-reconnect, optional tmux.
- **Safety:** warn when a server's identity key changes.
- **Restore** tabs and splits on restart.
- **AI helper:** Claude, OpenAI-compatible or Ollama. Suggests, never runs. Sends the
  question, system type and current folder; terminal text only when selected.

Added by the builder and accepted in the demo: encrypted vault, multi-line paste warning.

**Not included:** RDP, VNC, X server, jump hosts, session import, port forwarding,
snippets, sync.

**Would make it a failure:** losing or leaking a password, running a command the user did
not confirm, typing into the wrong server, feeling slow or heavy.

## Approaches considered

| | Trade-off |
|---|---|
| Tauri with xterm.js | Fastest route to polish, needs WebView2, more memory |
| **Pure Rust, native (chosen by the user)** | Lowest memory, single file, more to build |
| Electron | Ruled out: too heavy |

## Builder's calls

- **GUI:** egui with the OpenGL renderer. Redraws only on input or output.
- **Terminal engine:** `alacritty_terminal`. **SSH:** `russh`, `russh-sftp`.
  **Local shells:** `portable-pty`.
- **One SSH connection per terminal**, with its file list on the same connection, so a
  drop affects one terminal and the login happens once.
- **Following the folder** reads the login shell's `/proc/<pid>/cwd`, so nothing is typed
  into or changed in the user's shell. OSC 7 is honoured where a shell sends it. On
  servers without `/proc` the list simply does not follow.
- **Storage:** `data/` beside the exe. `portside.json` (hosts, folders, settings),
  `known_hosts.json`, `session.json` (tabs), `vault.json`. Written to a temporary file,
  then renamed.
- **Vault:** Argon2id key from a master password, XChaCha20-Poly1305 encryption. Created
  the first time a secret is saved. Without it, the app asks for passwords each time.
- **Transfers** write to a `.portside-part` file and rename when finished, which is
  also what makes resume work. Same-server copies run `cp` on the server.
- **Reconnect** backs off 1, 2, 4 ... 30 s and never retries a rejected login.

## Testing

Unit tests for the split tree, host store, vault, path handling, key encoding and
transfer planning. Integration tests against a real SSH/SFTP server run on this PC.
Screenshots of the real app compared with the demo.
