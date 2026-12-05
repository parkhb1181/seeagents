<div align="center">

<img src="web/public/brand/seeagents-mark.svg" alt="" width="88" />

# SeeAgents

**Every Claude Code, Codex and Antigravity session you are running — their subagents, and which of your accounts still has quota — in one window.**

Windows · macOS · English · 한국어 · 日本語 · 简体中文 · [한국어 README](README.ko.md)

</div>

<p align="center">
  <img src="docs/screenshots/split-drag-preview.jpg" alt="SeeAgents: the session list on the left, a session pane on the right, and a session being dragged onto the pane's right edge to open it side by side" width="800" />
  <br />
  <sub>Drag a session from the list onto a pane: the centre replaces it, either edge splits it. (Demo data.)</sub>
</p>

---

## Why

You run Claude Code in one terminal, Codex in another, maybe Antigravity too, and each of them quietly spins up
subagents. Then one of them waits for an approval you never saw, and another account hits its 5-hour limit in the
middle of a task. SeeAgents is the window for that:

- **It watches the sessions you already have.** Nothing has to be started from SeeAgents: it reads the session
  logs Claude Code, Codex and Antigravity already write on your computer.
- **It knows your limits.** With several accounts per provider, it shows each one's 5-hour and weekly quota and
  tells you which account to switch to before you run out.
- **It is a small native app.** Rust backend and a Tauri shell; your sessions never leave the computer unless you
  pair a phone or turn on external notifications.

**Not for you if** you run one agent in one terminal and never hit a limit, or you need Linux (Windows and macOS
only for now).

## What you see

SeeAgents shows you, live:

- **Which sessions are running, waiting for you, failed, stalled or done** — sorted by urgency.
- **What each subagent is doing right now** — choose a running session or subagent from **Agents** in the sidebar.
  Its conversation or tool activity opens in a resizable panel alongside your current session.
- **A split workspace** — drag sessions from the sidebar into up to four gapless panes, side by side.
- **Session search** — find user and assistant messages in top-level Claude Code and Codex conversations.
  Search skips subagent transcripts and log lines over 512 KiB. If the four-second search budget runs out,
  the sidebar flags the results as partial.
- **Workspace tools** — start a session, see files agents wrote (artifacts), schedule sessions (once, daily,
  weekly or every few hours), and browse installed agent skills and Claude plugins.
- **Which account to use next** — the multi-account quota advisor (5-hour / weekly limits, banked resets, reset
  times in your time zone) inherited from [nocap](https://github.com/hyukkyulee-samwon/nocap).
- **A tray icon with a face** — its expression tells you the most urgent state at a glance: idle, working,
  needs input (!), done (^^) or failed (××).

- **On your phone** — in Settings, enter an HTTPS relay URL or enable access on trusted Wi-Fi. Open **Mobile**
  and scan the QR code. The phone can show the board, read Claude Code and Codex transcripts and diffs, send
  messages, stop runs started by SeeAgents and answer pending approvals. The live output stream for sessions
  SeeAgents runs is available only on the desktop. Android users can install the [APK](https://github.com/parkhb1181/seeagents/releases/latest/download/seeagents-android.apk).
  On iPhone, add the page to the home screen.

The board reads transcripts locally. On macOS and Linux, choosing **Move to Trash** moves the original
Claude Code or Codex transcript, including a Claude session's subagent folder when present. If you pair a
phone, it can read session content. Session requests, replies and events are encrypted between it and your
computer. Direct Wi-Fi access serves the pairing page over plain HTTP. External notifications, if enabled,
send details such as the session title and project to your ntfy or webhook destination.
[Phone protocol](docs/REMOTE-PROTOCOL.md) · [Privacy](PRIVACY.md)

## Install

Download the latest installer from **Releases**:

| Platform | File |
| --- | --- |
| Windows 10/11 (x64) | `SeeAgents_<version>_x64-setup.exe` or `SeeAgents_<version>_x64_en-US.msi` |
| macOS 13+ (Apple Silicon) | `SeeAgents_<version>_aarch64.dmg` |

At startup SeeAgents automatically discovers local Claude Code and Codex logins. With the credential vault
enabled, macOS may ask for Keychain permission at startup. Every ten minutes SeeAgents checks files and local
apps for new logins. To add another account:

- **Claude** — *Add account → Claude* opens a terminal running Claude Code's own `claude auth login`; SeeAgents
  only reads the login it saves.
- **Codex** — sign in through OpenAI in your browser.
- **Antigravity** — sign in with the `agy` CLI (1.1.11 or newer), then press *Detect local logins*.

Quotas are checked every 10 minutes while the window is open and every 15 minutes otherwise; an account that
gets rate-limited is left alone for a while.

## How it decides a session's state

| State | Meaning |
| --- | --- |
| Running | The agent reports it is busy, a subagent is still working, or the transcript shows recent activity. A Claude Code or Codex session can appear here for 180 seconds after a write even if its process is unknown. |
| Needs input | The agent reports it is waiting, or an idle tool call appears to need a response. Pending approvals in sessions SeeAgents runs and Antigravity questions can appear here even with process checks off. |
| Failed | The session ended with an API or runtime error |
| Stopped | An unfinished Claude Code or Codex session has no owning process and has been quiet for over 30 minutes by default. SeeAgents can also detect when its own run was interrupted. |
| Done | The agent finished its turn. By default the board hides it after 30 minutes of inactivity. Sessions open in a pane stay visible beyond both the done timeout and the board's age limit. |

SeeAgents handles approvals and questions directly for sessions it runs. On macOS, enabling phone approvals
also installs Claude Code hooks for external sessions. With phone access on, a phone paired and the computer
idle for at least two minutes, you can answer eligible Claude Code prompts from the phone or SeeAgents. For other external
prompts, use **Go to window** and answer in the original terminal or app.

## Build from source

Requirements: Rust (stable, edition 2024), Node.js 20+, and on Windows the MSVC build tools and WebView2 runtime
(macOS: Xcode command line tools).

```bash
npm ci && npm --prefix web ci    # Tauri CLI (project-local) + web UI dependencies
npm run tauri build              # desktop app + installers (builds web/dist first)
```

Installers land in `src-tauri/target/release/bundle/` (`nsis/*-setup.exe` and `msi/*.msi` on Windows,
`dmg/*.dmg` on macOS). `npm run tauri dev` runs the app without packaging it.

The desktop app is a thin Tauri shell (`src-tauri/`) around the backend crate in this folder. The backend also
builds and runs on its own, as a CLI and a local server you can open in a browser:

```bash
npm --prefix web ci && npm --prefix web run build
cargo build --release            # backend + CLI: ./target/release/seeagents
cargo test && (cd web && npx vitest run) && (cd src-tauri && cargo test)
```

UI work without a backend: `cd web && npm run dev:mock` (realistic demo data).

On Windows, keep the checkout in a short path or set `CARGO_TARGET_DIR` (for example
`CARGO_TARGET_DIR=C:/t/seeagents npm run tauri build`), otherwise the MSVC linker may fail with `LNK1104`.

Releases (tags, updater signing key, code signing): [docs/RELEASE.md](docs/RELEASE.md).

## CLI

With **Automatic cross-model delegation** on and no `seeagents` command found, the desktop app links
`~/.local/bin/seeagents` to the desktop executable. The desktop executable runs every CLI command, the same as the standalone build.

You can also build the standalone CLI with `cargo build --release` in the repository root.
Run `seeagents cook` for an account recommendation, `status` for all accounts, or
`refresh` to request a sync and print the recommendation. A failed sync can still return cached quotas.
Use `seeagents cook --json`, `seeagents status --json` or `seeagents usage --days 30 --json` for
machine-readable quota and API-equivalent cost reports.
Use `./target/release/seeagents --help` for more commands. On Windows the binary is `target\release\seeagents.exe`.

## Code signing policy

Release binaries are built from this repository by GitHub Actions only (`.github/workflows/release.yml`); nothing
is built or signed on a personal machine. Every release is approved by hand before it is signed and published.

- Committers and reviewers: [parkhb1181](https://github.com/parkhb1181)
- Approvers: [parkhb1181](https://github.com/parkhb1181)

The code signing policy permits network transfers only as requested by the user or the person installing or
operating the app. The dashboard contacts connected providers for quotas and fetches public reset news.
Automatic desktop updates check the release service when enabled. Pairing a phone gives it access to session
content, and enabling external notifications sends selected notices to the configured destination. [Privacy](PRIVACY.md)

Windows code signing through the SignPath Foundation open-source program is being applied for; until it is in
place the installers are unsigned (see the release notes for the SmartScreen / Gatekeeper prompts).

## Credits and license

MIT. SeeAgents started from [nocap](https://github.com/hyukkyulee-samwon/nocap) (MIT) and ports the status and
transcript logic of agent-board. See [NOTICE](NOTICE) and [LICENSE](LICENSE).
Security reports: [SECURITY.md](SECURITY.md).
