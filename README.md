# SeeAgents

[한국어](README.ko.md) · [Download](https://github.com/parkhb1181/seeagents/releases/latest) · [Changelog](CHANGELOG.md)

SeeAgents is a desktop app for Claude Code, Codex and Antigravity (Gemini). Open sessions from different projects side by side, check which agent is waiting for an answer, and see how much quota each account has left.

![A Claude Code session waiting for approval beside a Codex session with a failed test run. The sidebar shows projects and account limits.](docs/brand/workspace.jpg)

## Install

Download the Windows x64 installer (`.exe` or `.msi`) or the Apple Silicon disk image (`.dmg`, macOS 13+) from [GitHub Releases](https://github.com/parkhb1181/seeagents/releases/latest). The workspace shown above is from `main`. To try changes made since the last release, [build from source](#build-from-source).

Open SeeAgents on the computer where you run your agents. It reads their local session logs. If you keep logs in another directory, add it in Settings. To see account limits, open **Accounts · limits**. You can add a Claude account through Claude Code’s login, sign in to Codex in the browser, or discover an existing Antigravity login from the `agy` CLI.

## Working with sessions

- Drag a session from the sidebar to the edge of an open pane to split it. One display supports up to eight panes, two support twelve, and three or more support sixteen. The grid button at the top right arranges open panes evenly.
- Click the pin beside a folder to keep it at the top in the order you pinned it. Right-click a project folder to hide or archive it. Restore it from **Hidden folders** or **Archive**. Each folder groups Codex exec runs and unattached subagents under **Agent and CLI runs**.
- Click the robot at the bottom of the sidebar to see running agents and their subagents. Select one to read its activity. For a session SeeAgents runs, you can answer a pending approval in the app.
- Type `/` in the message box for the commands available in that session. For example, once the current turn and any queued messages finish, `/handoff claude` starts a Claude session in the same project with context from the conversation. The earlier messages stay in the chat.
- **Accounts · limits** shows the remaining quota and reset times each provider reports. **Usage** counts tokens from local session logs and estimates what those tokens would cost at API prices.

## Local sessions and phone access

Turn on **Local session mode** in Settings to block external notifications and opening sessions in provider apps; a paired phone then sees only the sessions you share by typing `/phone` in them. When you send a prompt, the agent still contacts its model provider. The provider’s account and retention policies still apply. [Privacy](PRIVACY.md)

For phone access, pair your phone from **Mobile**. The connection stays on in local session mode. You can connect directly on trusted Wi-Fi or use an HTTPS relay. [Pairing protocol](docs/REMOTE-PROTOCOL.md) · [Relay setup](relay/README.md)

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

GitHub Actions builds release installers from a tagged commit. The maintainer, [parkhb1181](https://github.com/parkhb1181), reviews and approves releases. Windows installers are currently unsigned. The release guide covers signing and publishing. [Release guide](docs/RELEASE.md) · [Security reports](SECURITY.md)

## License

SeeAgents is licensed under the MIT License. Its account advisor comes from nocap, and its session status and transcript readers draw on agent-board. [License](LICENSE) · [Credits and notices](NOTICE)
