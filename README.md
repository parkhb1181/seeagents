![SeeAgents: every agent session in one window](docs/brand/banner.png)

# SeeAgents

[한국어](README.ko.md) · [Download](https://github.com/parkhb1181/seeagents/releases/latest) · [Changelog](CHANGELOG.md)

SeeAgents is a desktop app for Claude Code, Codex and Antigravity (Gemini). Open sessions from different projects side by side, check which agent is waiting for an answer, and see how much quota each account has left.

![Four sessions side by side; a request is allowed, a conversation is handed to another agent, and the accounts show their remaining quota.](docs/brand/demo.gif)

<sub>Recorded with demo data.</sub>

## Install

Download the Windows x64 installer (`.exe` or `.msi`) or the Apple Silicon disk image (`.dmg`, macOS 13+) from [GitHub Releases](https://github.com/parkhb1181/seeagents/releases/latest). To try changes made since the last release, [build from source](#build-from-source).

The installers are not signed with a paid certificate yet, so the first start shows a warning:

- **Windows:** in the SmartScreen window, choose **More info → Run anyway**.
- **macOS:** open the app once, then go to **System Settings → Privacy & Security** and choose **Open Anyway**.

Open SeeAgents on the computer where you run your agents. It reads their local session logs. If you keep logs in another directory, add it in Settings. To see account limits, open **Accounts · limits**. You can add a Claude account through Claude Code’s login, sign in to Codex in the browser, or discover an existing Antigravity login from the `agy` CLI.

## Before you connect an account

SeeAgents is an independent project. It is not affiliated with or endorsed by Anthropic, OpenAI or Google.

To show limits, it uses the login already on your computer, or one you add, to ask each provider for that account’s usage. These are the endpoints the providers’ own apps use, not documented public APIs, and the requests identify themselves the way those apps do. A provider can change or restrict them at any time, so check its terms if that matters to you. You can follow sessions without connecting any account, and switch each provider off in Settings. Logins stay on your computer. [What is stored and sent](PRIVACY.md)

## Working with sessions

- Drag a session from the sidebar to the edge of an open pane to split it. One display supports up to eight panes, two support twelve, and three or more support sixteen. The grid button at the top right arranges open panes evenly.
- Click the pin beside a folder to keep it at the top in the order you pinned it. Right-click a project folder to hide or archive it. Restore it from **Hidden folders** or **Archive**. Each folder groups Codex exec runs and unattached subagents under **Agent and CLI runs**.
- Click the robot at the bottom of the sidebar to see running agents and their subagents. Select one to read its activity. For a session SeeAgents runs, you can answer a pending approval in the app.
- Type `/` in the message box for the commands available in that session. You can also hand the conversation on by typing the whole command (it is not in the list): once the current turn and any queued messages finish, `/handoff claude` starts a Claude session in the same project with context from the conversation. The earlier messages stay in the chat.
- After a Claude turn, a likely next message appears above the message box. Press Tab or click it to put it in the box, then edit or send it. Turn this off under **Settings → Sessions · agents**.
- **Accounts · limits** shows the remaining quota and reset times each provider reports. **Usage** counts tokens from local session logs and estimates what those tokens would cost at API prices.

### Review changes

![A side-by-side diff with a review note under a changed line](docs/brand/review.jpg)

Open **Review Git changes** in a pane to stage, discard or commit files. Click beside a line to leave a note. Notes stay after a restart or a change of agent until you put them in the message.

### Hand a conversation to another agent

![The handoff dialog lists the folder, branch and number of uncommitted files](docs/brand/handoff.jpg)

Pick another agent in the model menu. Before it starts, you see which folder and branch it will work in and how many files are uncommitted.

### Compare accounts

![Accounts in the order SeeAgents suggests using them, with remaining quota, reset times and run-out warnings](docs/brand/accounts.jpg)

## Local sessions and phone access

Turn on **Local session mode** in Settings to block external notifications and opening sessions in provider apps; a paired phone then sees only the sessions you share by typing `/phone` in them. When you send a prompt, the agent still contacts its model provider. The provider’s account and retention policies still apply. [Privacy](PRIVACY.md)

**Phone access is experimental.** Pair your phone from **Mobile**, either directly from anywhere through Tailscale (installed on the computer only; the phone just scans a QR: turn on **Connect directly to this computer**, install Tailscale and sign in, allow Funnel once, scan), over an HTTPS relay you run yourself, or on trusted Wi-Fi (off by default, no app notifications). There is no public relay, and the APK on the release page only opens the author’s own relay. A phone can answer permission requests, but only the computer can let an agent run without asking. The connection stays on in local session mode. [Pairing protocol](docs/REMOTE-PROTOCOL.md) · [Relay setup](relay/README.md)

## Build from source

Use stable Rust and Node.js 22. On macOS, install the Xcode command line tools. On Windows, install the MSVC build tools and WebView2.

```sh
npm ci
npm --prefix web ci
npm run tauri dev
```

To build an installer, run `npm run tauri build`. The bundles are written to `src-tauri/target/release/bundle/`. To work on the UI with demo sessions, run `npm --prefix web run dev:mock`.

| Directory | Contents |
| --- | --- |
| `src/` | Rust CLI, local HTTP API, session readers and account sync |
| `src-tauri/` | Desktop window, menu bar and system tray |
| `web/` | React workspace shared by the desktop app and browser |
| `relay/`, `ios/`, `android/` | Optional phone relay and mobile clients |

From the repository root, run `npm --prefix web test` for the UI and `cargo test --locked` for the backend. After `npm --prefix web run build`, run `cargo test --locked --manifest-path src-tauri/Cargo.toml` for the desktop shell.

### CLI

Build the standalone CLI with `cargo build --release`. The binary is `target/release/seeagents` (`seeagents.exe` on Windows). The following examples assume the CLI is on your path.

```sh
seeagents status                 # Limits for each account
seeagents cook                   # Which account to use next
seeagents usage --days 7 --json  # Token use over the last week
```

## Code signing policy

GitHub Actions builds release installers from a tagged commit. The maintainer, [parkhb1181](https://github.com/parkhb1181), reviews and approves releases. Windows installers are currently unsigned, and the macOS app is not notarized. The release guide covers signing and publishing. [Release guide](docs/RELEASE.md) · [Security reports](SECURITY.md)

## License

SeeAgents is licensed under the MIT License. Its account advisor comes from nocap, and its session status and transcript readers draw on agent-board. [License](LICENSE) · [Credits and notices](NOTICE)

Claude, Codex, Gemini, Antigravity and their logos are trademarks of their owners and are used here only to identify those products.
