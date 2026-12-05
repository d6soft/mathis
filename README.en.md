# Mathis

*[Version française](README.md) (reference)*

Mathis is the desktop mail client from [D6SOFT](https://d6soft.fr): a single Rust binary with an [egui](https://github.com/emilk/egui) interface, for Linux, Windows and macOS. It reads, sorts, protects and sends the mail of all your mailboxes, with no account to create and no server in between.

**Download** (AppImage, Windows .exe installer, notarized dmg) and **what's new**: [mathis.d6soft.fr](https://mathis.d6soft.fr). Detailed history (in French): [CHANGELOG.md](CHANGELOG.md).

The interface is in French.

![Mathis](docs/fenetre.png)

## Features

- **All your mailboxes in one window**: accounts grouped by domain, unread counts and quota at a glance. Native IMAP and SMTP, with IDLE for real-time delivery.
- **Safe reading**: links checked before opening, trackers blocked, images shown on demand, origin analysed (SPF, DKIM, DMARC).
- **Safe sending**: warnings about dangerous attachments, click-tracking links and a reply diverted by a Reply-To header. Confirmation before writing to several visible recipients.
- **Sorting and spam**: local sorting rules, Thunderbird filter import, spammer list, one-click unsubscribe, reporting to abuse contacts.
- **Writing**: HTML or plain text, images pasted inline, scheduled sending, drafts saved automatically.
- **Lora**, the AI assistant: cleans up, suggests rules, summarises, spots mails still waiting for your answer. It runs on **your** engine (an OpenAI-compatible API key or Claude Code installed on the machine), and nothing is applied without your approval.
- **Full command line**, with JSON output for scripts.
- **Self-contained**: accounts, rules, spam list and cache stay on the machine. Passwords are read from the system keychain and never written to a file.

![Sorting rules](docs/regles.png)

## Requirements

| System | Runtime | Build |
|---|---|---|
| Linux | `secret-tool` (libsecret package) and a Secret Service keyring (GNOME Keyring, KWallet); `xdg-desktop-portal` for the "Save as" dialog; OpenGL | Stable Rust, a C compiler (for `ring`) |
| Windows | Windows Credential Manager | Stable Rust (MSVC), or `cargo xwin` from Linux or macOS |
| macOS 11+ | macOS Keychain | Stable Rust, Xcode Command Line Tools |

## Build

```bash
cargo build --release        # binary: target/release/mathis
cargo test
```

- **Windows from Linux or macOS**: `cargo xwin build --release --target x86_64-pc-windows-msvc` ([cargo-xwin](https://github.com/rust-cross/cargo-xwin)).
- **Universal macOS binary**: build `aarch64-apple-darwin` and `x86_64-apple-darwin`, then merge them with `lipo`.

The light mobile versions (Android, iOS) share this code (`src/mobile.rs`, `android/`), but their packaging is not published here.

## Usage

`mathis` opens the window. Accounts are added in **Paramètres › Comptes**, and a domain's servers are detected automatically.

The command line works without the window (`mathis --help`). `--json` gives machine-readable output. Exit codes: `0` done, `1` server or network error, `2` usage, `3` not found.

| Command | Purpose |
|---|---|
| `mathis comptes [--verifier]` | Accounts, and a check of each password command |
| `mathis liste <compte> [--dossier X] [-n N]` | Latest messages, nothing marked as read |
| `mathis lire <compte> <uid> [--brut]` | One message as text, or the raw `.eml` |
| `mathis envoyer <compte> --a … --sujet … --corps …` | Send over SMTP, copy to Sent |
| `mathis chercher "<mots>"` | Full-text search in the cache, all folders |
| `mathis regles liste \| ajouter \| importer` | Sorting rules, Thunderbird import |
| `mathis spam liste \| decider` | Spammer list |
| `mathis abus <compte> <uid>… [--envoyer]` | Abuse contacts for a scam |

Files: `~/.config/mathis/` (`mathis.toml`, `comptes.toml`, `regles.json`), Maildir cache in `~/.local/share/mathis/`.

The D6SOFT account (vault shared between machines, community spam score) is optional. It is only active when the API is provided at build time (`MATHIS_API_D6SOFT`) or set in `[coffre] api`.

## License

GNU GPL v3 or later, see [LICENSE](LICENSE). © D6SOFT.
