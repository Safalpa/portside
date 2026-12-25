# Security

## Which version to use

Use 0.1.1 or later. Version 0.1.0 had the problems listed below.

## Reporting a problem

Open an issue that says you found a security problem, **without the details**, and ask how to send them privately.

## The review of 26 December 2026

The code was reviewed with the help of an AI (Claude), which also wrote much of it. That is useful, but it isn't an independent audit. All 487 open-source packages in the project were also checked against the [OSV](https://osv.dev) list of published vulnerabilities, with none found.

### Fixed in 0.1.1

| Problem | Seriousness |
| --- | --- |
| With a key file and its passphrase saved, a dishonest server could ask for a password and be sent the passphrase | High |
| Text shown in a local terminal could make the app open a folder on another computer, which can expose a Windows login | High |
| Windows could load a planted DLL from the folder the exe was in, such as Downloads | High |
| Opening a terminal in, copying or deleting a folder with a specially made name could run a command on that server, with some shells | Medium |
| Any connected server could silently replace the clipboard | Medium |
| A paste could hide Enter or other control keys, and inside tmux several lines were pasted without the warning | Medium |
| On a shared server, an unfinished copy could be read by others or redirected through a link | Medium |
| A copied program could keep its set-user-ID permission | Medium |
| An AI key could be sent over an unencrypted connection, or to a new address after the address was changed | Medium |
| Server identities proved with the outdated SHA-1 were accepted | Low |
| A server could fill the PC's memory through endless command output or a file opened for editing | Low |

The `attacks` part of `examples/drive.rs` and the unit tests try many of these against the app.

### How secrets are kept

- The vault uses Argon2id (64 MB, 3 passes) and XChaCha20-Poly1305. Changes made to the file by someone else are detected.
- Only current encryption is offered to servers, including a key exchange designed to withstand quantum computers.
- Host names, addresses and user names are **not** encrypted. They are in `data/portside.json`.

### Good to know

- The vault stays unlocked until you close the app. Lock your PC when you walk away.
- Anyone who can change files in the Portside folder can change what it does. Keep it somewhere only you can write to.
- If the app crashes, or a save never reaches the server, the file you were editing stays in the Windows temp folder under `portside-edit`.
- The exe isn't signed, so download it only from this repository.
