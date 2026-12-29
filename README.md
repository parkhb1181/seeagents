![SeeAgents](docs/brand/banner.png)

[한국어](README.ko.md) · [Download](https://github.com/parkhb1181/seeagents/releases/latest) · [Guide](docs/GUIDE.md) · [Changelog](CHANGELOG.md)

Run a few Claude Code, Codex and Antigravity sessions at once and you lose track of which one is waiting for you. SeeAgents is a desktop app that puts them in one window. If you have several accounts, it also shows which ones still have quota.

![Four sessions side by side; a request is approved and a conversation is handed to another agent](docs/brand/demo.gif)

## Install

SeeAgents runs the agents' own command-line tools, so have at least one installed and signed in: [Claude Code](https://code.claude.com/docs/en/setup) (`claude`), [Codex](https://developers.openai.com/codex/cli) (`codex`) or the [Antigravity CLI](https://antigravity.google/docs/getting-started/?tab=cli) (`agy`). Without one you can still read existing sessions.

Get it from the [releases page](https://github.com/parkhb1181/seeagents/releases/latest): `.exe` or `.msi` for Windows x64, `.dmg` for Apple Silicon Macs on macOS 13 or later.

The builds aren't signed yet, so your system blocks them once. To open the app:

- **macOS**: open the `.dmg`, drag SeeAgents to Applications and start it. Close the warning, then go to **System Settings → Privacy & Security**, scroll down and choose **Open Anyway**.
- **Windows**: run the installer and choose **More info → Run anyway** in the blue warning.

The Claude Code, Codex and Antigravity sessions already on your computer show up in the list on the left. Click one to read it and carry on from the box at the bottom, or click **New session** to start fresh. Connect an account only if you want to see how much quota is left.

## What it does

**Sessions side by side.** Drag one from the list to split the window. You can pick up an idle session by sending it a message. Sessions started in SeeAgents also ask for permission there; the ones you started in a terminal are answered in that terminal, though a paired phone can answer Claude Code's once you turn that on.

**Handing work to another agent.** Pick one in the model menu, or type `/handoff claude`. If the agent is busy, the handoff waits until it finishes. The new agent gets excerpts, not the whole transcript: the working folder's path, your first and latest requests, recent replies, the names of edited files and failed tool results.

**Reviewing changes before you commit.** Leave notes next to the lines and send them to the agent together. Staging and committing are on the same screen.

![A diff with a note under a changed line](docs/brand/review.jpg)

**Choosing an account.** SeeAgents suggests which account to use first, going by remaining quota and reset times, and warns when a limit is likely to run out before it resets.

![Accounts in the suggested order](docs/brand/accounts.jpg)

## If you connect an account

To read your limits, SeeAgents calls undocumented APIs, the same ones the official apps use, and sends the same client name they do. They can stop working without notice, and using them may go against a provider's terms. Read those first. Each provider can be switched off in Settings.

Your login stays on your computer and is only ever sent to the company that issued it. [PRIVACY.md](PRIVACY.md) lists everything the app reads and sends.

This is a personal project with no ties to Anthropic, OpenAI or Google.

## On your phone (Labs)

Reading and answering sessions from a phone is still being tested, so it's off. Turn it on in **Settings → Labs** and a **Phone** entry appears. Install Tailscale (free) on the computer and it works from anywhere; the phone only scans a QR. The [guide](docs/GUIDE.md#phone-access) explains how.

## Building it

You need stable Rust and Node.js 22, plus the Xcode command line tools on macOS or the MSVC build tools and WebView2 on Windows.

```sh
npm ci
npm --prefix web ci
npm run tauri dev     # or `npm run tauri build` for installers
```

For UI work, `npm --prefix web run dev:mock` is quicker: it runs just the interface with made-up sessions.

The Rust backend and CLI are in `src/`, the desktop shell in `src-tauri/`, the React UI in `web/`, and the phone code in `relay/`, `ios/` and `android/`. The [guide](docs/GUIDE.md#tests) has the test commands.

## Code signing policy

GitHub Actions builds releases from a tagged commit, and the maintainer, [parkhb1181](https://github.com/parkhb1181), reviews and approves them. For now the Windows installers are unsigned and the macOS app isn't notarized. [Release guide](docs/RELEASE.md)

## License

[MIT](LICENSE). The account advisor is based on nocap; the code that reads session status and transcripts is based on agent-board. See [NOTICE](NOTICE) for credits.

Report bugs in [issues](https://github.com/parkhb1181/seeagents/issues), and security problems as described in [SECURITY.md](SECURITY.md).

<sub>All screenshots use demo data. Product names and logos belong to their owners.</sub>
