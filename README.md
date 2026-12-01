<div align="center">

<img src="web/public/brand/seeagents-mark.svg" alt="" width="88" />

# SeeAgents

**See every AI coding agent you are running — and every subagent they spawned — in one window.**

Windows · macOS · English · 한국어 · 日本語 · 简体中文 · [한국어 README](README.ko.md)

</div>

<p align="center">
  <img src="docs/screenshots/split-drag-preview.jpg" alt="SeeAgents: the session list on the left, a session pane on the right, and a session being dragged onto the pane's right edge to open it side by side" width="800" />
  <br />
  <sub>Drag a session from the list onto a pane: the centre replaces it, either edge splits it. (Demo data.)</sub>
</p>

---

You run Claude Code in one terminal, Codex in another, and each of them quietly spins up subagents. SeeAgents reads
their local session logs and shows you, live:

- **Which sessions are running, waiting for you, failed, stalled or done** — sorted by urgency.
- **What each subagent is doing right now** — tool calls, files touched, elapsed time and a de-duplicated token
  estimate, folded into one line above the composer and expandable on demand.
- **A split workspace** — drag sessions from the sidebar into up to four gapless panes, side by side.
- **A sidebar like Claude's** — start a new session, search the full text of every past conversation, see the
  files agents wrote (artifacts), schedule sessions (once, daily, weekly or every few hours), and list the skills
  and plugins installed for each agent.
- **Which account to use next** — the multi-account quota advisor (5-hour / weekly limits, banked resets, reset
  times in your time zone) inherited from [nocap](https://github.com/hyukkyulee-samwon/nocap).
- **A tray icon with a face** — its expression tells you the most urgent state at a glance: idle, working,
  needs input (!), done (^^) or failed (××).

- **On your phone** — open **Mobile** in the sidebar and scan the QR. The page it opens pairs the phone; on
  Android it also offers the app ([APK](https://github.com/parkhb1181/seeagents/releases/latest/download/seeagents-android.apk),
  no store needed), on iPhone add it to the home screen. The phone gets the same
  view: read sessions, send messages, stop runs, and answer permission prompts while you are away. Directly on the
  same Wi-Fi, or through a relay you run (`relay/`); everything is encrypted so only the phone and this computer can
  read it. Details: [docs/MOBILE.md](docs/MOBILE.md).

Everything stays on your computer. Logs are only ever read; nothing about your conversations leaves the machine.
See [PRIVACY.md](PRIVACY.md).

## Install

Download the latest installer from **Releases**:

| Platform | File |
| --- | --- |
| Windows 10/11 (x64) | `SeeAgents_<version>_x64-setup.exe` or `SeeAgents_<version>_x64_en-US.msi` |
| macOS 13+ (Apple Silicon) | `SeeAgents_<version>_aarch64.dmg` |

On first launch SeeAgents offers to detect the Claude Code / Codex / Antigravity logins already on your computer.
You can also add more accounts through the browser sign-in of each provider.

## How it decides a session's state

| State | Meaning |
| --- | --- |
| Running | The owning process is alive and the log changed recently |
| Needs input | A tool call is waiting and the agent process reports it is idle (permission prompt or question) |
| Failed | The session ended with an API or runtime error |
| Stopped | No live process and no new log entries for 30 minutes (configurable) |
| Done | The agent sent its final answer; hidden after 30 minutes (configurable) |

SeeAgents cannot answer another program's permission prompt; "Go to window" brings that terminal or app to the
front instead.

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
npm --prefix web run build
cargo build --release            # backend + CLI: ./target/release/seeagents
cargo test && (cd web && npx vitest run) && (cd src-tauri && cargo test)
```

UI work without a backend: `cd web && npm run dev:mock` (realistic demo data).

On Windows, keep the checkout in a short path or set `CARGO_TARGET_DIR` (for example
`CARGO_TARGET_DIR=C:/t/seeagents npm run tauri build`), otherwise the MSVC linker may fail with `LNK1104`.

Releases (tags, updater signing key, code signing): [docs/RELEASE.md](docs/RELEASE.md).

## CLI

`seeagents cook` (which account to use next), `seeagents status`, `seeagents refresh`, `seeagents --mcp`
(stdio MCP server for Claude Desktop and other MCP clients), `seeagents version`.

## Code signing policy

Release binaries are built from this repository by GitHub Actions only (`.github/workflows/release.yml`); nothing
is built or signed on a personal machine. Every release is approved by hand before it is signed and published.

- Committers and reviewers: [parkhb1181](https://github.com/parkhb1181)
- Approvers: [parkhb1181](https://github.com/parkhb1181)

Privacy: this program will not transfer any information to other networked systems unless specifically requested
by the user or the person installing or operating it. The requests it makes when you use those features (quota
checks with the accounts you connect, optional reset news, update checks) are listed in [PRIVACY.md](PRIVACY.md).

Windows code signing through the SignPath Foundation open-source program is being applied for; until it is in
place the installers are unsigned (see the release notes for the SmartScreen / Gatekeeper prompts).

## Credits and license

MIT. SeeAgents started from [nocap](https://github.com/hyukkyulee-samwon/nocap) (MIT) and ports the status and
transcript logic of agent-board. See [NOTICE](NOTICE) and [LICENSE](LICENSE).
Security reports: [SECURITY.md](SECURITY.md).
